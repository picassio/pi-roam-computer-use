//! What this computer is and how its desktop stands: the version, whether there is a desktop to work on, and whether its
//! screen is locked. Locked is what logind says of the user's graphical session (LockedHint, or not the one on the screen),
//! or a screen saver on the session bus that is active. A virtual desktop (Xvfb) has neither: it is never locked.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::json;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::desktop::{self, Desktop, Found, own_uid};
use crate::wire::{Failure, Fields, SYSTEM, failure, fields};
use crate::{atspi, x11};

/// What the screen savers of the desktops call themselves on the session bus, and their objects.
const SCREEN_SAVERS: [(&str, &str); 5] = [
	("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver"),
	("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
	("org.mate.ScreenSaver", "/org/mate/ScreenSaver"),
	("org.cinnamon.ScreenSaver", "/org/cinnamon/ScreenSaver"),
	("org.xfce.ScreenSaver", "/org/xfce/ScreenSaver"),
];

/// What a status says of what can never be seen or operated.
const LIMITS: &str = "Wayland desktops are not supported yet: X11 and virtual desktops (Xvfb) are. Apps that run as root or \
	as another user can't be operated. Apps that show their accessibility only when asked (Qt, Chromium, Electron, Java) need \
	it turned on first: the permissions request does that. X gives keys only to the window in front: without mayDisturb a key \
	is done through what has the focus (editing keys in a field, Return and Space), any other needs mayDisturb. The live view \
	is not on Linux yet.";

/// The `status` request.
pub fn status() -> Fields {
	let mut status = fields(json!({
		"system": SYSTEM,
		"osVersion": version(),
		"limits": LIMITS,
	}));
	let found = desktop::find();
	let desktop = match &found {
		Found::Here(desktop) => Some(desktop),
		Found::Wayland(why) | Found::None(why) => {
			status.insert("problem".into(), json!(why));
			None
		}
	};
	status.insert("signedIn".into(), json!(desktop.is_some()));
	status.insert("locked".into(), json!(desktop.is_some() && locked()));
	if matches!(found, Found::Wayland(_)) {
		status.insert("session".into(), json!("wayland"));
	}
	let Some(desktop) = desktop else {
		status.insert("permissions".into(), json!([]));
		return status;
	};
	status.insert("session".into(), json!("x11"));
	status.insert("display".into(), json!(desktop.display));
	if let Err(problem) = x11::x() {
		status.insert("problem".into(), json!(problem.message));
	} else if let Err(problem) = atspi::bus() {
		status.insert("problem".into(), json!(problem.message));
	}
	let enabled = atspi::enabled(desktop);
	let permissions = enabled.map(|granted| {
		json!({
			"id": "accessibility",
			"name": "Apps that ask first show their accessibility (org.a11y.Status IsEnabled)",
			"granted": granted,
		})
	});
	status.insert("permissions".into(), json!(permissions.into_iter().collect::<Vec<_>>()));
	status
}

/// The `permissions` request: tells the apps that ask first to show their accessibility; answers as `status`.
pub fn permissions() -> Result<Fields, Failure> {
	if let Found::Here(desktop) = desktop::find()
		&& atspi::enabled(&desktop) == Some(false)
	{
		atspi::enable(&desktop)
			.map_err(|error| failure("failed", format!("accessibility can't be turned on: {error}")))?;
	}
	Ok(status())
}

/// The distribution and the kernel: `Ubuntu 24.04.1 LTS (6.8.0-51-generic)`.
fn version() -> String {
	let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
	let name = release
		.lines()
		.find_map(|line| line.strip_prefix("PRETTY_NAME="))
		.map(|name| name.trim_matches('"').to_owned())
		.unwrap_or_else(|| "Linux".to_owned());
	let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
	format!("{name} ({})", kernel.trim())
}

/// How long one look at the lock holds: it is asked before every step of an action.
const FRESH: Duration = Duration::from_millis(300);

static LOOKED: Mutex<Option<(Instant, bool)>> = Mutex::new(None);

/// Whether the screen is locked, or shows what is not the user's desktop.
pub fn locked() -> bool {
	let mut looked = LOOKED.lock().unwrap();
	if let Some((when, locked)) = *looked
		&& when.elapsed() < FRESH
	{
		return locked;
	}
	let now = match x11::x() {
		Ok(x) => session_locked().unwrap_or(false) || screen_saver_on(&x.desktop),
		Err(_) => false,
	};
	*looked = Some((Instant::now(), now));
	now
}

/// What logind says of this user's graphical sessions: locked where one is locked, or none of them is on the screen;
/// nothing where the user has none (a virtual desktop) or logind does not answer.
fn session_locked() -> Option<bool> {
	let bus = Connection::system().ok()?;
	let manager = atspi::Node {
		bus: "org.freedesktop.login1".to_owned(),
		path: "/org/freedesktop/login1".to_owned(),
	};
	let sessions: Vec<(String, u32, String, String, OwnedObjectPath)> =
		atspi::call(&bus, &manager, "org.freedesktop.login1.Manager", "ListSessions", &()).ok()?;
	let uid = own_uid();
	let mut graphical = Vec::new();
	for (_, owner, _, _, path) in sessions.into_iter().filter(|session| session.1 == uid) {
		let session = atspi::Node {
			bus: manager.bus.clone(),
			path: path.as_str().to_owned(),
		};
		let get = |name: &str| atspi::property(&bus, &session, "org.freedesktop.login1.Session", name).ok();
		let kind = get("Type")
			.and_then(|value| String::try_from(value).ok())
			.unwrap_or_default();
		if !matches!(kind.as_str(), "x11" | "wayland" | "mir") {
			continue;
		}
		let flag = |value: Option<OwnedValue>| value.and_then(|value| bool::try_from(value).ok()).unwrap_or(false);
		graphical.push((owner, flag(get("Active")), flag(get("LockedHint"))));
	}
	Some(is_locked(&graphical))
}

/// Whether sessions `(user, active, locked hint)` leave the screen locked: none is on the screen and unlocked.
fn is_locked(graphical: &[(u32, bool, bool)]) -> bool {
	!graphical.is_empty() && graphical.iter().all(|(_, active, locked)| !active || *locked)
}

/// Whether a screen saver of the desktop is active: it shows itself, locked or about to be.
fn screen_saver_on(desktop: &Desktop) -> bool {
	let Ok(bus) = atspi::session(desktop) else {
		return false;
	};
	let daemon = atspi::Node {
		bus: "org.freedesktop.DBus".to_owned(),
		path: "/org/freedesktop/DBus".to_owned(),
	};
	SCREEN_SAVERS.iter().any(|(name, path)| {
		// Asked only of one that runs: a question would start one that does not.
		let runs: bool = atspi::call(&bus, &daemon, "org.freedesktop.DBus", "NameHasOwner", &(*name,)).unwrap_or(false);
		let saver = atspi::Node {
			bus: (*name).to_owned(),
			path: (*path).to_owned(),
		};
		runs && atspi::call::<_, bool>(&bus, &saver, name, "GetActive", &()).unwrap_or(false)
	})
}

/// Whether the screen shows the user's desktop: there is one, and it is not locked.
pub fn desktop_shown() -> bool {
	x11::x().is_ok() && !locked()
}

/// Refuses where there is no desktop to work on, or its screen is locked.
pub fn need_desktop() -> Result<(), Failure> {
	x11::x()?;
	if locked() {
		let message = "The screen is locked: someone at this computer has to unlock it. Nothing is done there; what is open \
			can still be read.";
		return Err(failure("locked", message));
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_session_locked_or_away_from_the_screen_is_locked() {
		assert!(!is_locked(&[]));
		assert!(!is_locked(&[(1000, true, false)]));
		assert!(is_locked(&[(1000, true, true)]));
		assert!(is_locked(&[(1000, false, false)]));
		assert!(!is_locked(&[(1000, false, false), (1000, true, false)]));
	}

	#[test]
	fn the_version_names_the_kernel() {
		assert!(version().ends_with(')'));
	}
}

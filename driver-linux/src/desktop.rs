//! Where the person's desktop is: its X display and the key to it (Xauthority), its session bus and the accessibility bus.
//! A driver started over SSH has none of them in its environment: it takes them from a program of the same user that runs
//! in the desktop, the newest one. Wayland is not supported yet: a desktop of Wayland is said to be one, and refused.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// A desktop this driver can work on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Desktop {
	/// `:0`, `:99`.
	pub display: String,
	pub xauthority: Option<PathBuf>,
	/// The session bus's address.
	pub session_bus: Option<String>,
	/// `AT_SPI_BUS_ADDRESS` where the desktop sets it; else the session bus is asked.
	pub accessibility_bus: Option<String>,
	/// The program it was found in; none where this process runs in it.
	pub found_in: Option<u32>,
}

/// What was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
	Here(Desktop),
	/// A Wayland session: why it is refused, for a person.
	Wayland(String),
	/// No desktop: why, for a person.
	None(String),
}

/// What the environment of a process says.
type Environment = HashMap<String, String>;

/// Looks for the desktop: this process's own environment first, then the newest program of this user that has a display.
pub fn find() -> Found {
	let own: Environment = std::env::vars().collect();
	let uid = own_uid();
	let chosen = if own.contains_key("DISPLAY") || own.contains_key("WAYLAND_DISPLAY") {
		Some((None, own))
	} else {
		newest_with_display(uid).map(|(pid, environment)| (Some(pid), environment))
	};
	let Some((found_in, environment)) = chosen else {
		return Found::None(
			"no desktop of this user's runs here: nobody is signed in at the screen as this user, or the desktop runs as \
			 another one. On a machine without a screen, start Xvfb and a session bus first."
				.to_owned(),
		);
	};
	decide(&environment, found_in, uid)
}

/// What an environment says of its desktop.
fn decide(environment: &Environment, found_in: Option<u32>, uid: u32) -> Found {
	let get = |name: &str| environment.get(name).filter(|value| !value.is_empty()).cloned();
	let wayland = get("WAYLAND_DISPLAY").is_some() || get("XDG_SESSION_TYPE").as_deref() == Some("wayland");
	if wayland {
		return Found::Wayland(
			"this desktop runs Wayland, which the Linux driver does not support yet: it works on X11. Sign in with an X11 \
			 session (\"Ubuntu on Xorg\" at the sign-in screen), or use a virtual desktop (Xvfb)."
				.to_owned(),
		);
	}
	let Some(display) = get("DISPLAY") else {
		return Found::None("the desktop has no X display".to_owned());
	};
	let runtime = get("XDG_RUNTIME_DIR").unwrap_or_else(|| format!("/run/user/{uid}"));
	let user_bus = Path::new(&runtime).join("bus");
	let session_bus = get("DBUS_SESSION_BUS_ADDRESS")
		.or_else(|| user_bus.exists().then(|| format!("unix:path={}", user_bus.display())));
	let home = get("HOME").map(PathBuf::from);
	let xauthority = get("XAUTHORITY")
		.map(PathBuf::from)
		.or_else(|| home.map(|home| home.join(".Xauthority")).filter(|file| file.exists()));
	Found::Here(Desktop {
		display,
		xauthority,
		session_bus,
		accessibility_bus: get("AT_SPI_BUS_ADDRESS"),
		found_in,
	})
}

/// The user this process runs as.
pub fn own_uid() -> u32 {
	std::fs::metadata("/proc/self").map(|own| own.uid()).unwrap_or(u32::MAX)
}

/// The newest program of user `uid` whose environment names a display that is there.
fn newest_with_display(uid: u32) -> Option<(u32, Environment)> {
	let mut best: Option<(u64, u32, Environment)> = None;
	for entry in std::fs::read_dir("/proc").ok()?.flatten() {
		let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
			continue;
		};
		if pid == std::process::id() || entry.metadata().map(|data| data.uid()).ok() != Some(uid) {
			continue;
		}
		let Ok(bytes) = std::fs::read(entry.path().join("environ")) else {
			continue;
		};
		let environment = environment(&bytes);
		let display = environment.get("DISPLAY");
		let shown = display.is_some_and(|display| is_there(display)) || environment.contains_key("WAYLAND_DISPLAY");
		if !shown {
			continue;
		}
		let started = started(pid).unwrap_or(0);
		if best.as_ref().is_none_or(|(when, _, _)| started > *when) {
			best = Some((started, pid, environment));
		}
	}
	best.map(|(_, pid, environment)| (pid, environment))
}

/// The variables in the bytes of `/proc/<pid>/environ`.
fn environment(bytes: &[u8]) -> Environment {
	bytes
		.split(|byte| *byte == 0)
		.filter_map(|pair| std::str::from_utf8(pair).ok())
		.filter_map(|pair| pair.split_once('='))
		.map(|(name, value)| (name.to_owned(), value.to_owned()))
		.collect()
}

/// When process `pid` started, in clock ticks since the computer did.
fn started(pid: u32) -> Option<u64> {
	let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
	// The name in parentheses may hold spaces: the fields count from after it.
	let rest = &stat[stat.rfind(')')? + 2..];
	rest.split(' ').nth(19)?.parse().ok()
}

/// Whether the X server of a display like `:1` or `:1.0` listens on this computer; one on another (`host:0`) counts.
fn is_there(display: &str) -> bool {
	let Some(local) = display.strip_prefix(':') else {
		return !display.is_empty();
	};
	let number = local.split('.').next().unwrap_or(local);
	Path::new("/tmp/.X11-unix").join(format!("X{number}")).exists()
}

/// The cookie in an Xauthority file for a display's number, connected to as `family` and `address`: its name and data.
pub fn cookie(file: &Path, family: u16, address: &[u8], number: &str) -> Option<(Vec<u8>, Vec<u8>)> {
	let bytes = std::fs::read(file).ok()?;
	let entries = entries(&bytes);
	const WILD: u16 = 65535;
	entries
		.into_iter()
		.find(|entry| {
			(entry.family == WILD || entry.family == family && entry.address == address)
				&& (entry.number.is_empty() || entry.number == number.as_bytes())
				&& entry.name == b"MIT-MAGIC-COOKIE-1"
		})
		.map(|entry| (entry.name, entry.data))
}

#[derive(Debug, PartialEq)]
struct Entry {
	family: u16,
	address: Vec<u8>,
	number: Vec<u8>,
	name: Vec<u8>,
	data: Vec<u8>,
}

/// The entries of an Xauthority file: a family, then four counted strings, all numbers big endian.
fn entries(mut bytes: &[u8]) -> Vec<Entry> {
	fn number(bytes: &mut &[u8]) -> Option<u16> {
		let (head, rest) = bytes.split_at_checked(2)?;
		*bytes = rest;
		Some(u16::from_be_bytes([head[0], head[1]]))
	}
	fn counted(bytes: &mut &[u8]) -> Option<Vec<u8>> {
		let length = number(bytes)? as usize;
		let (head, rest) = bytes.split_at_checked(length)?;
		*bytes = rest;
		Some(head.to_vec())
	}
	let mut found = Vec::new();
	let mut next = || -> Option<Entry> {
		Some(Entry {
			family: number(&mut bytes)?,
			address: counted(&mut bytes)?,
			number: counted(&mut bytes)?,
			name: counted(&mut bytes)?,
			data: counted(&mut bytes)?,
		})
	};
	while let Some(entry) = next() {
		found.push(entry);
	}
	found
}

#[cfg(test)]
mod tests {
	use super::*;

	fn environment(pairs: &[(&str, &str)]) -> Environment {
		pairs
			.iter()
			.map(|(name, value)| (name.to_string(), value.to_string()))
			.collect()
	}

	#[test]
	fn a_wayland_desktop_is_said_to_be_one() {
		let wayland = environment(&[("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-0")]);
		assert!(matches!(decide(&wayland, None, 1000), Found::Wayland(_)));
		let by_type = environment(&[("DISPLAY", ":0"), ("XDG_SESSION_TYPE", "wayland")]);
		assert!(matches!(decide(&by_type, None, 1000), Found::Wayland(_)));
	}

	#[test]
	fn an_x11_desktop_brings_its_buses() {
		let x11 = environment(&[
			("DISPLAY", ":99"),
			("DBUS_SESSION_BUS_ADDRESS", "unix:path=/tmp/bus"),
			("AT_SPI_BUS_ADDRESS", "unix:path=/tmp/a11y"),
			("XAUTHORITY", "/tmp/key"),
		]);
		let Found::Here(desktop) = decide(&x11, Some(7), 1000) else {
			panic!("no desktop")
		};
		assert_eq!(desktop.display, ":99");
		assert_eq!(desktop.session_bus.as_deref(), Some("unix:path=/tmp/bus"));
		assert_eq!(desktop.accessibility_bus.as_deref(), Some("unix:path=/tmp/a11y"));
		assert_eq!(desktop.xauthority, Some(PathBuf::from("/tmp/key")));
		assert_eq!(desktop.found_in, Some(7));
		assert!(matches!(decide(&environment(&[]), None, 1000), Found::None(_)));
	}

	#[test]
	fn a_process_environment_is_read() {
		let read = super::environment(b"DISPLAY=:1\0HOME=/home/a\0broken\0EMPTY=\0");
		assert_eq!(read.get("DISPLAY").map(String::as_str), Some(":1"));
		assert_eq!(read.get("EMPTY").map(String::as_str), Some(""));
		assert_eq!(read.len(), 3);
	}

	#[test]
	fn the_cookie_of_a_display_is_found() {
		let mut file = Vec::new();
		let mut entry = |family: u16, address: &[u8], number: &[u8], data: &[u8]| {
			file.extend_from_slice(&family.to_be_bytes());
			for part in [address, number, b"MIT-MAGIC-COOKIE-1", data] {
				file.extend_from_slice(&(part.len() as u16).to_be_bytes());
				file.extend_from_slice(part);
			}
		};
		entry(256, b"box", b"0", b"zero");
		entry(256, b"box", b"99", b"ninety-nine");
		entry(65535, b"", b"5", b"wild");
		let path = std::env::temp_dir().join(format!("xauth-test-{}", std::process::id()));
		std::fs::write(&path, &file).unwrap();
		assert_eq!(cookie(&path, 256, b"box", "99").unwrap().1, b"ninety-nine");
		assert_eq!(cookie(&path, 256, b"box", "0").unwrap().1, b"zero");
		assert_eq!(cookie(&path, 256, b"other", "5").unwrap().1, b"wild");
		assert_eq!(cookie(&path, 256, b"other", "0"), None);
		std::fs::remove_file(&path).unwrap();
		assert_eq!(entries(&file[..file.len() - 1]).len(), 2);
	}
}

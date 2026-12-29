//! The apps with windows and their windows, front to back; and the app and window a request names. An app is a process
//! with windows on the X server; its name is the one it gives its accessibility, else its window class, else its program's.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::atspi;
use crate::desktop::own_uid;
use crate::wire::{Failure, Fields, Request, failure, fields};
use crate::x11::{Rect, X, x};

/// A place in a window, in its points: x, y, width, height. A point is a pixel on X11.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
	pub x: f64,
	pub y: f64,
	pub width: f64,
	pub height: f64,
}

impl Frame {
	pub fn numbers(&self) -> [i64; 4] {
		[self.x, self.y, self.width, self.height].map(|number| number.round() as i64)
	}

	pub fn is_empty(&self) -> bool {
		self.width <= 0.0 || self.height <= 0.0
	}

	/// The part of this frame inside `other`; empty where they don't meet.
	pub fn inside(&self, other: &Frame) -> Frame {
		let x = self.x.max(other.x);
		let y = self.y.max(other.y);
		let width = (self.x + self.width).min(other.x + other.width) - x;
		let height = (self.y + self.height).min(other.y + other.height) - y;
		Frame {
			x,
			y,
			width: width.max(0.0),
			height: height.max(0.0),
		}
	}

	pub fn middle(&self) -> (f64, f64) {
		(self.x + self.width / 2.0, self.y + self.height / 2.0)
	}

	pub fn holds(&self, (x, y): (f64, f64)) -> bool {
		x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
	}
}

/// A window of an app.
#[derive(Clone, Debug)]
pub struct Window {
	/// Its number on the X server.
	pub xid: u32,
	pub pid: u32,
	pub title: String,
	/// Where it is on the screen, without the window manager's frame.
	pub place: Rect,
	/// Shown: mapped, not minimized.
	pub on_screen: bool,
}

impl Window {
	pub fn number(&self) -> i64 {
		i64::from(self.xid)
	}

	pub fn fields(&self) -> Fields {
		let at = [self.place.x, self.place.y, self.place.width, self.place.height];
		fields(json!({ "window": self.number(), "title": self.title, "at": at, "onScreen": self.on_screen }))
	}

	/// The whole window in its own points.
	pub fn whole(&self) -> Frame {
		Frame {
			x: 0.0,
			y: 0.0,
			width: self.place.width.into(),
			height: self.place.height.into(),
		}
	}

	/// A place on the screen as this window's points. Apps give odd places for what is not shown: any number fits.
	pub fn points(&self, (x, y, width, height): (i32, i32, i32, i32)) -> Frame {
		Frame {
			x: f64::from(x) - f64::from(self.place.x),
			y: f64::from(y) - f64::from(self.place.y),
			width: width.into(),
			height: height.into(),
		}
	}

	/// A place in this window as a place on the screen.
	pub fn screen(&self, (x, y): (f64, f64)) -> (i32, i32) {
		(
			self.place.x.saturating_add(x.round() as i32),
			self.place.y.saturating_add(y.round() as i32),
		)
	}
}

/// An app: a process with windows.
#[derive(Clone, Debug)]
pub struct App {
	pub pid: u32,
	pub name: String,
	/// What names it wherever it runs: its window class, else its program's file name.
	pub id: String,
	/// It runs as another user, as root most often: kept away.
	pub other_user: bool,
}

/// The windows of every app, the front one first.
pub fn windows(x: &X) -> Vec<Window> {
	let mut found: Vec<Window> = x
		.clients()
		.into_iter()
		.rev()
		.filter_map(|xid| {
			Some(Window {
				xid,
				pid: x.pid(xid)?,
				title: x.title(xid),
				place: x.place(xid)?,
				on_screen: x.is_shown(xid),
			})
		})
		.collect();
	found.retain(|window| window.place.width > 1 && window.place.height > 1);
	found
}

/// What the accessibility bus calls the apps it knows, by process; asked again after a moment.
fn accessible_names() -> HashMap<u32, String> {
	static ASKED: Mutex<Option<(Instant, HashMap<u32, String>)>> = Mutex::new(None);
	let mut asked = ASKED.lock().unwrap();
	if let Some((when, names)) = asked.as_ref()
		&& when.elapsed() < Duration::from_secs(2)
	{
		return names.clone();
	}
	let Ok(bus) = atspi::bus() else {
		return HashMap::new();
	};
	let names: HashMap<u32, String> = atspi::apps(&bus)
		.unwrap_or_default()
		.into_iter()
		.map(|(app, pid)| (pid, atspi::name(&bus, &app)))
		.filter(|(_, name)| !name.is_empty())
		.collect();
	*asked = Some((Instant::now(), names.clone()));
	names
}

/// What answers call the app of process `pid`.
pub fn name_of(x: &X, pid: u32) -> String {
	let window = windows(x)
		.into_iter()
		.find(|window| window.pid == pid)
		.map_or(0, |window| window.xid);
	app(x, pid, window, &accessible_names()).name
}

/// The app of process `pid`, `window` one of its windows.
fn app(x: &X, pid: u32, window: u32, names: &HashMap<u32, String>) -> App {
	let program = std::fs::read_link(format!("/proc/{pid}/exe"))
		.ok()
		.and_then(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()));
	let command = std::fs::read_to_string(format!("/proc/{pid}/comm"))
		.map(|name| name.trim().to_owned())
		.ok();
	let class = x.class(window);
	let name = names
		.get(&pid)
		.cloned()
		.or_else(|| class.clone())
		.or(command)
		.unwrap_or_else(|| pid.to_string());
	let id = class.or(program).unwrap_or_else(|| name.clone());
	let uid = std::fs::metadata(format!("/proc/{pid}")).map(|data| data.uid()).ok();
	App {
		pid,
		name,
		id,
		other_user: uid.is_some_and(|uid| uid != own_uid()),
	}
}

/// The apps of `windows`, in the order of their front window.
fn open_apps(x: &X, windows: &[Window]) -> Vec<App> {
	let names = accessible_names();
	let mut open: Vec<App> = Vec::new();
	for window in windows {
		if !open.iter().any(|app| app.pid == window.pid) {
			open.push(app(x, window.pid, window.xid, &names));
		}
	}
	open
}

/// The process of the app in front: of its window, or without a window manager of the one with the keyboard.
pub fn front_process(x: &X) -> Option<u32> {
	x.active().or_else(|| x.focused()).and_then(|window| x.pid(window))
}

/// The `apps` request: the apps with windows, or the one named, each with its windows.
pub fn apps(request: &Request) -> Result<Fields, Failure> {
	let x = x()?;
	let all = windows(&x);
	let open = open_apps(&x, &all);
	let front = front_process(&x);
	let listed = match request.app.as_deref() {
		Some(name) => named(name, &open)?,
		None => open,
	};
	let rows: Vec<_> = listed
		.into_iter()
		.map(|app| {
			let own: Vec<_> = all
				.iter()
				.filter(|window| window.pid == app.pid)
				.map(Window::fields)
				.collect();
			let mut row = fields(json!({
				"app": app.name, "bundle": app.id, "pid": app.pid, "inFront": Some(app.pid) == front, "windows": own,
			}));
			if app.other_user {
				row.insert("administrator".into(), json!(true));
			}
			row
		})
		.collect();
	Ok(fields(json!({ "apps": rows })))
}

/// The apps that `name` names: its process id, its name or its id, in any case; else one word of its name. An app may be
/// several processes, each with windows of its own.
fn named(name: &str, open: &[App]) -> Result<Vec<App>, Failure> {
	let wanted = name.to_lowercase();
	let fits: [&dyn Fn(&App) -> bool; 2] = [
		&|app| app.pid.to_string() == wanted || app.name.to_lowercase() == wanted || app.id.to_lowercase() == wanted,
		&|app| app.name.to_lowercase().split_whitespace().any(|word| word == wanted),
	];
	for fits in fits {
		let found: Vec<App> = open.iter().filter(|app| fits(app)).cloned().collect();
		if !found.is_empty() {
			return Ok(found);
		}
	}
	let mut names: Vec<String> = open.iter().map(|app| app.name.clone()).collect();
	names.sort();
	names.dedup();
	Err(failure(
		"no_app",
		format!("{name} has no window open. Open are: {}.", names.join(", ")),
	))
}

/// What an action works on: an app and one of its windows.
#[derive(Clone, Debug)]
pub struct Target {
	pub app: App,
	pub window: Window,
}

/// The app and window a request names: without `window`, the front one of the app's windows that are shown.
pub fn target(request: &Request) -> Result<Target, Failure> {
	let name = request
		.app
		.as_deref()
		.ok_or_else(|| failure("bad_request", "name an app: its name, its id or its process id"))?;
	let x = x()?;
	let all = windows(&x);
	let open = open_apps(&x, &all);
	let apps = named(name, &open)?;
	let own: Vec<&Window> = all
		.iter()
		.filter(|window| apps.iter().any(|app| app.pid == window.pid))
		.collect();
	let found = match &request.window {
		Some(wanted) => {
			let title = wanted.to_lowercase();
			own.iter()
				.find(|window| window.number().to_string() == *wanted)
				.or_else(|| own.iter().find(|window| window.title.to_lowercase().contains(&title)))
				.ok_or_else(|| {
					let there: Vec<_> = own.iter().map(|window| window.fields()).collect();
					failure("no_window", format!("{name} has no window {wanted}"))
						.with(fields(json!({ "windows": there })))
				})?
		}
		None => own
			.iter()
			.find(|window| window.on_screen)
			.or(own.first())
			.ok_or_else(|| failure("no_window", format!("{name} has no window")))?,
	};
	let app = apps
		.into_iter()
		.find(|app| app.pid == found.pid)
		.ok_or_else(|| failure("gone", format!("{name} is gone")))?;
	if app.other_user {
		let message = format!(
			"{} runs as another user (root, most often): the driver keeps away from it, as anything it did there would be \
			 done with that user's rights.",
			app.name
		);
		return Err(failure("not_permitted", message));
	}
	Ok(Target {
		window: (*found).clone(),
		app,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	fn app(pid: u32, name: &str, id: &str) -> App {
		App {
			pid,
			name: name.to_owned(),
			id: id.to_owned(),
			other_user: false,
		}
	}

	#[test]
	fn an_app_is_named_by_its_name_its_id_its_process_or_a_word() {
		let open = [
			app(10, "Text Editor", "gnome-text-editor"),
			app(20, "conformance", "Conformance"),
		];
		let pids = |name: &str| named(name, &open).map(|apps| apps.iter().map(|app| app.pid).collect::<Vec<_>>());
		assert_eq!(pids("text editor").unwrap(), [10]);
		assert_eq!(pids("GNOME-text-editor").unwrap(), [10]);
		assert_eq!(pids("20").unwrap(), [20]);
		assert_eq!(pids("editor").unwrap(), [10]);
		let missing = named("calc", &open).unwrap_err();
		assert_eq!(missing.code, "no_app");
		assert!(
			missing.message.contains("Text Editor, conformance"),
			"{}",
			missing.message
		);
	}

	#[test]
	fn places_are_counted_from_the_window() {
		let window = Window {
			xid: 5,
			pid: 1,
			title: "t".into(),
			place: Rect {
				x: 100,
				y: 50,
				width: 400,
				height: 300,
			},
			on_screen: true,
		};
		assert_eq!(window.points((110, 70, 20, 10)).numbers(), [10, 20, 20, 10]);
		assert_eq!(window.screen((10.4, 20.6)), (110, 71));
		assert_eq!(window.whole().numbers(), [0, 0, 400, 300]);
		let frame = Frame {
			x: 10.0,
			y: 10.0,
			width: 10.0,
			height: 10.0,
		};
		assert!(frame.holds((15.0, 19.9)) && !frame.holds((20.0, 15.0)));
	}
}

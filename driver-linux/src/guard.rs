//! The promise of the background: an action leaves the window in front, the keyboard, the order of the windows and the
//! pointer as they were. All are read before and after; a change nobody at the computer can have made fails the action,
//! loudly. An app in front is refused: someone is using it.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::apps::{App, Target, front_process, name_of, windows};
use crate::elements::{Element, Reader};
use crate::wire::{Answer, Failure, Fields, Request, failure, fields};
use crate::x11::{X, x};
use crate::{person, screenshot, system, turn};

/// What must not change.
pub struct Surroundings {
	/// The app in front and its window; none where the window manager does not say.
	front: Option<u32>,
	front_window: Option<u32>,
	/// Who gets what is typed, and where the server has the focus.
	keyboard: Option<u32>,
	focus: Option<u32>,
	pointer: (i32, i32),
	/// The apps' windows, the front one first, with their processes.
	order: Vec<(u32, u32)>,
}

impl Surroundings {
	pub fn now() -> Result<Self, Failure> {
		let x = x()?;
		let front_window = x.active();
		Ok(Surroundings {
			front: front_window
				.and_then(|window| x.pid(window))
				.or_else(|| front_process(&x)),
			front_window,
			keyboard: x.focused().and_then(|window| x.pid(window)),
			focus: x.focus(),
			pointer: x.pointer().map(|(at, _, _)| at).unwrap_or_default(),
			order: windows(&x)
				.into_iter()
				.filter(|window| window.on_screen)
				.map(|window| (window.xid, window.pid))
				.collect(),
		})
	}

	/// Whether another window is in front now, or the focus is elsewhere.
	pub fn moved(&self, now: &Surroundings) -> bool {
		self.front_window != now.front_window || self.focus != now.focus
	}

	fn fields(&self, target: &Target) -> Value {
		let name = |pid: Option<u32>| match pid {
			None => String::new(),
			Some(pid) if pid == target.app.pid => target.app.name.clone(),
			Some(pid) => app_name(pid),
		};
		json!({
			"front": name(self.front),
			"keyboard": self.keyboard.map_or("unknown".to_owned(), |pid| name(Some(pid))),
			"pointer": [self.pointer.0, self.pointer.1],
			"windowOrder": self.order.iter().take(6).map(|(window, _)| window).collect::<Vec<_>>(),
		})
	}

	/// The windows of other apps above the first window of app `pid`.
	fn above(&self, pid: u32) -> HashSet<u32> {
		self.order
			.iter()
			.take_while(|(_, own)| *own != pid)
			.map(|(window, _)| *window)
			.collect()
	}

	/// Whether app `pid` has a window above one in `later` that was above all of its windows here.
	fn raised(&self, pid: u32, later: &Surroundings) -> bool {
		let there: HashSet<u32> = later.order.iter().map(|(window, _)| *window).collect();
		let above = later.above(pid);
		self.above(pid)
			.intersection(&there)
			.any(|window| !above.contains(window))
	}
}

/// An app's name, as an answer says it.
fn app_name(pid: u32) -> String {
	x().map(|x| name_of(&x, pid)).unwrap_or_else(|_| pid.to_string())
}

/// Whether an action on `target` may take its next step: it is still wanted, the screen is not locked, no person has
/// brought the app to the front or put the keyboard into it since, and nobody drags in the window. Asked right before every
/// single step.
pub fn go_on(target: &Target) -> Result<(), Failure> {
	turn::go_on()?;
	system::need_desktop()?;
	let x = x()?;
	if is_in_use(&x, &target.app) {
		return Err(in_use(target, "It was stopped there."));
	}
	if is_dragged(&x, target) {
		Err(dragging(target))
	} else {
		Ok(())
	}
}

/// Whether someone uses the app: it is in front, or has the keyboard.
fn is_in_use(x: &X, app: &App) -> bool {
	let pid = Some(app.pid);
	front_process(x) == pid || x.focused().and_then(|window| x.pid(window)) == pid
}

/// Whether someone holds a mouse button over the target's window: a window behind may be dragged onto.
fn is_dragged(x: &X, target: &Target) -> bool {
	x.pointer()
		.is_some_and(|(_, held, under)| held && under != 0 && x.client_of(under) == Some(target.window.xid))
}

fn dragging(target: &Target) -> Failure {
	let name = &target.app.name;
	let message = format!("Someone is dragging in this window of {name}: nothing more was done. Try again later.");
	failure("busy", message)
}

/// Waits up to a second for a drag in the target's window to end.
fn wait_for_drag(target: &Target) -> Result<(), Failure> {
	let x = x()?;
	let deadline = Instant::now() + Duration::from_secs(1);
	while is_dragged(&x, target) {
		if Instant::now() > deadline {
			return Err(dragging(target));
		}
		std::thread::sleep(Duration::from_millis(20));
	}
	Ok(())
}

pub fn in_use(target: &Target, what: &str) -> Failure {
	let message = format!(
		"{} is in front: someone is using it. {what} Act once another app is in front.",
		target.app.name
	);
	failure("in_use", message)
}

/// Refuses input of the driver's own (XTest) while the person uses the computer: it would mix with theirs.
pub fn need_pause() -> Result<(), Failure> {
	if person::uses() {
		let message = "Someone is using this computer's mouse or keyboard right now: this needs a pause in it. Nothing was \
			done; try again in a moment.";
		return Err(failure("busy", message));
	}
	Ok(())
}

/// How long the effects of an action get before the surroundings are read again.
pub const SETTLE: Duration = Duration::from_millis(150);

/// Does `act` on `target`, and answers what it says with the surroundings before and after.
pub fn guarded(
	reader: &mut Reader,
	target: &Target,
	request: &Request,
	act: impl FnOnce(&mut Reader) -> Result<Fields, Failure>,
) -> Result<Answer, Failure> {
	// Before anything is looked at: what the drag did is not the action's.
	wait_for_drag(target)?;
	let before = Surroundings::now()?;
	if before.front == Some(target.app.pid) {
		return Err(in_use(target, "Nothing was done."));
	}
	let started = Instant::now();
	let shown = (request.see.as_deref() == Some("changes")).then(|| reader.snapshot(target));
	let mut fields = act(reader)?;
	std::thread::sleep(SETTLE);
	let after = Surroundings::now()?;
	fields.insert(
		"surroundings".into(),
		json!({ "before": before.fields(target), "after": after.fields(target) }),
	);
	let touched = person::idle() < started.elapsed();
	if touched {
		let note = "A person used this computer meanwhile: what changed around may be theirs.";
		fields.insert("note".into(), json!(note));
	}
	if before.raised(target.app.pid, &after) {
		fields.insert("raised".into(), json!(true));
	}
	check(&before, &after, target, request, touched, &fields)?;
	seen(reader, target, request, shown, fields)
}

/// Fails an action that changed what it must leave alone.
fn check(
	before: &Surroundings,
	after: &Surroundings,
	target: &Target,
	request: &Request,
	touched: bool,
	fields: &Fields,
) -> Result<(), Failure> {
	let (pid, name) = (Some(target.app.pid), &target.app.name);
	let broke =
		|code, what: String| Err(failure(code, format!("The action was done, but {what}")).with(fields.clone()));
	// Not a person's doing: whoever moves to an app also brings it to the front.
	if after.keyboard == pid && before.keyboard != pid && after.front != pid {
		return broke(
			"took_keyboard",
			format!("{name} has the keyboard now: what a person types goes there."),
		);
	}
	if touched {
		return Ok(());
	}
	if before.front != after.front && after.front == pid {
		let front = before.front.map(app_name).unwrap_or_default();
		return match give_back(before) {
			true if request.may_disturb => Ok(()),
			true => broke(
				"took_focus",
				format!(
					"{name} came to the front with it for a moment: {front} is in front again. Say mayDisturb: true if that \
					 is all right."
				),
			),
			false => broke("took_focus", format!("{name} came to the front with it.")),
		};
	}
	if fields.contains_key("raised") && !request.may_disturb {
		return broke("raised_window", "it brought the window above others.".to_owned());
	}
	if before.pointer != after.pointer {
		return broke("moved_pointer", "the pointer moved with it.".to_owned());
	}
	Ok(())
}

/// Brings the window that was in front there again, or without a window manager the focus where it was; answers whether
/// it is.
pub fn give_back(before: &Surroundings) -> bool {
	let Ok(x) = x() else { return false };
	let Some(window) = before.front_window else {
		return before
			.focus
			.is_some_and(|focus| x.set_focus(focus).is_ok() && x.focus() == Some(focus));
	};
	if x.activate(window).is_err() {
		return false;
	}
	let deadline = Instant::now() + Duration::from_millis(600);
	while x.active() != Some(window) {
		if Instant::now() > deadline {
			return false;
		}
		std::thread::sleep(Duration::from_millis(20));
	}
	true
}

/// Adds what the caller asked to see of the window after an action.
fn seen(
	reader: &mut Reader,
	target: &Target,
	request: &Request,
	shown: Option<Vec<(String, Element)>>,
	mut fields: Fields,
) -> Result<Answer, Failure> {
	if request.see.is_none() {
		return Ok(fields.into());
	}
	if let Some(shown) = shown {
		let later = reader.snapshot(target);
		fields.insert("changes".into(), Value::Object(changes(reader, target, &shown, &later)));
	}
	if request.see.as_deref() != Some("screenshot") {
		return Ok(fields.into());
	}
	// The action may have closed its window; what it did still counts.
	match screenshot::picture(target, request) {
		Ok(picture) => {
			fields.insert("screenshot".into(), Value::Object(picture.fields));
			Ok(Answer {
				fields,
				bytes: picture.bytes,
			})
		}
		Err(failure) => {
			fields.insert("screenshotFailed".into(), json!(failure.message));
			Ok(fields.into())
		}
	}
}

/// The most rows a list of changes has.
const MOST_ROWS: usize = 25;

/// What differs in `later`: elements that came, went, or say something else; the first of each.
fn changes(reader: &mut Reader, target: &Target, before: &[(String, Element)], later: &[(String, Element)]) -> Fields {
	let find = |rows: &[(String, Element)], name: &str| rows.iter().position(|(own, _)| own == name);
	let same = |a: &Element, b: &Element| a.label == b.label && a.value == b.value && a.states == b.states;
	let came = later.iter().filter(|(name, _)| find(before, name).is_none());
	let went = before.iter().filter(|(name, _)| find(later, name).is_none());
	let changed = later
		.iter()
		.filter(|(name, item)| find(before, name).is_some_and(|at| !same(&before[at].1, item)));
	let lists: [(&str, Vec<&Element>); 3] = [
		("came", came.map(|(_, item)| item).collect()),
		("went", went.map(|(_, item)| item).collect()),
		("changed", changed.map(|(_, item)| item).collect()),
	];
	let mut fields = fields(json!({}));
	for (name, rows) in lists {
		let first: Vec<_> = rows
			.iter()
			.take(MOST_ROWS)
			.map(|item| reader.fields(item, target.app.pid))
			.collect();
		fields.insert(name.into(), json!(first));
		if rows.len() > MOST_ROWS {
			fields.insert(format!("{name}More"), json!(rows.len() - MOST_ROWS));
		}
	}
	fields
}

#[cfg(test)]
mod tests {
	use super::*;

	fn around(order: &[(u32, u32)]) -> Surroundings {
		Surroundings {
			front: order.first().map(|(_, pid)| *pid),
			front_window: order.first().map(|(window, _)| *window),
			keyboard: None,
			focus: None,
			pointer: (0, 0),
			order: order.to_vec(),
		}
	}

	#[test]
	fn a_window_that_came_above_another_is_raised() {
		let before = around(&[(1, 100), (2, 200), (3, 300)]);
		assert!(!before.raised(300, &around(&[(1, 100), (2, 200), (3, 300)])));
		assert!(before.raised(300, &around(&[(1, 100), (3, 300), (2, 200)])));
		// One that went away is no window it came above.
		assert!(!before.raised(300, &around(&[(1, 100), (3, 300)])));
	}
}

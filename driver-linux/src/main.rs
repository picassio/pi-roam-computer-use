//! pi-phone's Linux driver of the computer-use protocol (`docs/protocol.md`): one process per computer, driven over its
//! input and output in binary frames (`wire.rs`). It ends with its input. Requests run one after the other on a thread of
//! their own. It works on X11 desktops, a person's or a virtual one (Xvfb), through the apps' accessibility (AT-SPI);
//! Wayland is not supported yet. Started over SSH, it finds the desktop of the same user by itself (`desktop.rs`).
//!
//! `computer-use permissions` prints the status as one JSON line and exits.

mod actions;
mod apps;
mod atspi;
mod desktop;
mod elements;
mod guard;
mod keys;
mod person;
mod screenshot;
mod system;
mod turn;
mod wire;
mod x11;

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::elements::Reader;
use crate::wire::{Answer, Failure, Output, Pieces, Request, failure, kind, read_frame};

fn main() {
	let arguments: Vec<String> = std::env::args().skip(1).collect();
	let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
	match arguments[..] {
		[] => serve(std::io::stdin().lock(), std::io::stdout()),
		["permissions"] => {
			let _ = writeln!(std::io::stdout(), "{}", serde_json::Value::Object(system::status()));
		}
		_ => std::process::exit(2),
	}
}

/// Answers what comes in on `input` until it ends.
fn serve(mut input: impl std::io::Read, output: impl Write + Send + 'static) {
	let output = Output::start(output);
	let (ask, asked) = mpsc::channel();
	let desk = Desk {
		asked: Arc::new(Mutex::new(asked)),
		output: output.clone(),
	};
	desk.start();
	output.send_fields(kind::HELLO, 0, wire::hello());
	take(&mut input, &ask, &output);
	end_for_sure();
	// An action under way ends as it would have. What waits is dropped.
	ENDING.store(true, Ordering::Relaxed);
	drop(ask);
	let deadline = Instant::now() + LAST_ACTION;
	while turn::is_running() && Instant::now() < deadline {
		std::thread::sleep(Duration::from_millis(10));
	}
}

/// Whether the input has ended.
static ENDING: AtomicBool = AtomicBool::new(false);

/// How long an action under way may still take once the input has ended.
const LAST_ACTION: Duration = Duration::from_secs(15);

/// Ends the process even if something it waits for never comes.
fn end_for_sure() {
	std::thread::spawn(|| {
		std::thread::sleep(LAST_ACTION + Duration::from_secs(5));
		std::process::exit(1);
	});
}

/// The live view is not on Linux yet.
fn no_view() -> Failure {
	failure("unsupported", "the live view is not on Linux yet")
}

/// Does what is never kept waiting by other requests: giving one up, ending a stream, a viewer's hands. Answers whether it
/// was such a request.
fn at_once(id: u32, request: &Request, output: &Output) -> bool {
	match request.r#do.as_str() {
		"cancel" => {
			if let Some(taken) = request.request
				&& turn::take_back(taken)
			{
				output.send_fields(kind::FAILURE, taken, turn::stopped().fields());
			}
			reply(output, id, Ok(wire::Fields::new().into()));
		}
		// There is never a stream to end.
		"unview" => reply(output, id, Ok(wire::Fields::new().into())),
		"control" => reply(output, id, Err(no_view())),
		_ => return false,
	}
	true
}

fn reply(output: &Output, id: u32, answer: Result<Answer, Failure>) {
	match answer {
		Ok(Answer { fields, bytes }) => {
			if let Some(bytes) = bytes {
				output.send(kind::BYTES, id, bytes);
			}
			output.send_fields(kind::ANSWER, id, fields);
		}
		Err(failure) => output.send_fields(kind::FAILURE, id, failure.fields()),
	}
}

/// Hands on what comes in until it ends.
fn take(input: &mut impl std::io::Read, ask: &mpsc::Sender<(u32, Request)>, output: &Output) {
	let heard = end_in_silence();
	let mut pieces = Pieces::default();
	loop {
		let next = read_frame(input).and_then(|frame| pieces.take(frame));
		let _ = heard.send(());
		match next {
			Ok(Some(message)) => {
				if message.kind != kind::REQUEST {
					// Input and feedback belong to a live view, which there is not.
					continue;
				}
				match Request::read(&message.body) {
					Ok(request) => {
						if !at_once(message.id, &request, output) {
							turn::wait(message.id);
							let _ = ask.send((message.id, request));
						}
					}
					Err(failure) => reply(output, message.id, Err(failure)),
				}
			}
			Ok(None) => {}
			Err(error) => {
				if error.kind() == std::io::ErrorKind::InvalidData {
					eprintln!("computer-use: the input is broken: {error}");
				}
				return;
			}
		}
	}
}

/// How long the plugin may say nothing: one that uses the driver pings it more often.
const SILENCE: Duration = Duration::from_secs(10 * 60);

/// Ends the process once nothing was heard for long. When the sender is gone the input has ended: the process then ends
/// in its own way.
fn end_in_silence() -> mpsc::Sender<()> {
	let (heard, wait) = mpsc::channel();
	std::thread::spawn(move || {
		if is_silent(&wait, SILENCE) {
			std::process::exit(0);
		}
	});
	heard
}

/// Waits until nothing was heard for `most`; answers whether that came before the end of it all.
fn is_silent(heard: &mpsc::Receiver<()>, most: Duration) -> bool {
	loop {
		match heard.recv_timeout(most) {
			Ok(()) => {}
			Err(mpsc::RecvTimeoutError::Timeout) => return true,
			Err(mpsc::RecvTimeoutError::Disconnected) => return false,
		}
	}
}

/// How long a request may take: the plugin waits no longer than 45 seconds for one.
const LONGEST: Duration = Duration::from_secs(40);

/// Where requests are taken from and answered.
#[derive(Clone)]
struct Desk {
	asked: Arc<Mutex<mpsc::Receiver<(u32, Request)>>>,
	output: Output,
}

impl Desk {
	/// Runs requests, and sees to it that one app that never answers holds up only what was asked of it.
	fn start(self) {
		let own = self.clone();
		std::thread::spawn(move || own.work());
		std::thread::spawn(move || {
			loop {
				std::thread::sleep(Duration::from_secs(1));
				if let Some(id) = turn::give_up(LONGEST) {
					let own = self.clone();
					std::thread::spawn(move || own.work());
					let message = "the app did not answer in time: it may be hanging. What was asked may still happen.";
					reply(&self.output, id, Err(failure("failed", message)));
				}
			}
		});
	}

	/// Runs requests in their order, until the input ends or this thread is given up.
	fn work(&self) {
		turn::take_over();
		let mut reader = Reader::new();
		loop {
			let next = self.asked.lock().unwrap().recv();
			let Ok((id, request)) = next else { return };
			if ENDING.load(Ordering::Relaxed) {
				return;
			}
			if !turn::begin(id) {
				continue;
			}
			let shown = system::desktop_shown();
			let answer = answer(&request, &mut reader);
			// What was read for nobody is not sent either.
			let answer = answer.and_then(|answer| turn::go_on().map(|()| answer));
			let answer = match while_locked(&request.r#do) {
				WhileLocked::Refused => unless_locked(answer),
				WhileLocked::Read => marked(answer, !(shown && system::desktop_shown())),
				WhileLocked::Answered => answer,
			};
			if !turn::end() {
				return;
			}
			reply(&self.output, id, answer);
		}
	}
}

/// Withholds what a screen showed that was locked meanwhile, in a refusal too: only how much was typed is still said.
fn unless_locked(answer: Result<Answer, Failure>) -> Result<Answer, Failure> {
	if system::locked() {
		let typed = answer
			.as_ref()
			.err()
			.and_then(|failure| failure.more.get("typed").cloned());
		let locked = system::need_desktop()
			.err()
			.unwrap_or_else(|| failure("locked", "the screen is locked"));
		return Err(locked.with(typed.map(|typed| ("typed".to_owned(), typed)).into_iter().collect()));
	}
	answer
}

/// What a request gets while the screen does not show the person's desktop, as pi-phone's Windows driver does it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhileLocked {
	/// Its answer, as always: it says nothing of the screen.
	Answered,
	/// Its answer, marked `locked: true`: it only reads what the apps hold. pi-phone's owner decided on 2026-12-27 that a
	/// locked computer can still be read.
	Read,
	/// Refused with `locked`: it would act on the computer.
	Refused,
}

fn while_locked(asked: &str) -> WhileLocked {
	match asked {
		"status" | "permissions" | "ping" => WhileLocked::Answered,
		"apps" | "tree" | "screenshot" => WhileLocked::Read,
		_ => WhileLocked::Refused,
	}
}

/// Whether a request is refused while the screen is locked.
fn refused_while_locked(asked: &str) -> bool {
	while_locked(asked) == WhileLocked::Refused
}

/// What was read, its refusal too, marked `locked: true` where the screen was locked meanwhile.
fn marked(answer: Result<Answer, Failure>, locked: bool) -> Result<Answer, Failure> {
	if !locked {
		return answer;
	}
	let mark = || wire::fields(serde_json::json!({ "locked": true }));
	match answer {
		Ok(mut answer) => {
			answer.fields.append(&mut mark());
			Ok(answer)
		}
		Err(failure) => Err(failure.with(mark())),
	}
}

/// The microseconds of the clock pictures would be captured by: the system's monotonic one.
fn micros() -> u64 {
	static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
	START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// Answers a request: what it did or found.
fn answer(request: &Request, reader: &mut Reader) -> Result<Answer, Failure> {
	if refused_while_locked(&request.r#do) {
		system::need_desktop()?;
	}
	match request.r#do.as_str() {
		"status" => Ok(system::status().into()),
		"permissions" => Ok(system::permissions()?.into()),
		"ping" => Ok(wire::fields(serde_json::json!({ "at": micros() })).into()),
		"apps" => Ok(apps::apps(request)?.into()),
		"tree" => Ok(reader.tree(request)?.into()),
		"screenshot" => screenshot::screenshot(request),
		"press" => actions::press(reader, request),
		"type" => actions::type_text(reader, request),
		"key" => actions::key(reader, request),
		"click" => actions::click(reader, request),
		"scroll" => actions::scroll(reader, request),
		"close_menu" => actions::close_menu(reader, request),
		"view" => Err(no_view()),
		other => Err(failure("bad_request", format!("unknown request {other}"))),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn an_input_that_ended_is_no_silence() {
		let (heard, wait) = mpsc::channel();
		heard.send(()).unwrap();
		drop(heard);
		assert!(!is_silent(&wait, Duration::from_secs(60)));
		let (_heard, wait) = mpsc::channel();
		assert!(is_silent(&wait, Duration::from_millis(1)));
	}

	// The owner's decision (PP-688): a locked screen still lets apps, elements and window pictures be read; what would act
	// on the computer stays refused.
	#[test]
	fn a_locked_screen_is_still_read_but_not_acted_on() {
		for asked in ["apps", "tree", "screenshot", "status", "permissions", "ping"] {
			assert!(!refused_while_locked(asked), "{asked} is refused while locked");
		}
		for asked in [
			"press",
			"type",
			"key",
			"click",
			"scroll",
			"close_menu",
			"view",
			"anything else",
		] {
			assert!(refused_while_locked(asked), "{asked} is answered while locked");
		}
		assert_eq!(while_locked("tree"), WhileLocked::Read);
		assert_eq!(while_locked("status"), WhileLocked::Answered);
	}

	#[test]
	fn what_was_read_while_locked_says_so() {
		let read = || Ok(Answer::from(wire::fields(serde_json::json!({ "elements": [] }))));
		let fields = |answer: Result<Answer, Failure>| answer.map(|answer| answer.fields).unwrap();
		assert_eq!(
			fields(marked(read(), true)).get("locked"),
			Some(&serde_json::json!(true))
		);
		assert_eq!(fields(marked(read(), false)).get("locked"), None);
		let refused = marked(Err(failure("failed", "no picture")), true)
			.err()
			.unwrap()
			.fields();
		assert_eq!(refused.get("locked"), Some(&serde_json::json!(true)));
		assert_eq!(refused.get("code"), Some(&serde_json::json!("failed")));
	}
}

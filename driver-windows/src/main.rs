//! The Windows driver: one process per computer, driven over its input and output in binary frames (`wire.rs`). It ends
//! with its input. Requests run one after the other on a thread of their own.
//!
//! Started where there is no desktop (over SSH, by a service) it brings itself into the person's (`bridge.rs`).
//! `computer-use permissions` prints the status as one JSON line and exits.

// No console: one would open a window in the person's desktop.
#![windows_subsystem = "windows"]

mod actions;
mod apps;
mod bridge;
mod capture;
mod caret;
mod changes;
mod clock;
mod elements;
mod encode;
mod guard;
mod input;
mod keys;
mod line;
mod menus;
mod messages;
mod person;
mod pixels;
mod pointer;
mod queue;
mod screens;
mod screenshot;
mod session;
mod system;
mod turn;
mod view;
mod wire;

use std::fs::File;
use std::io::Write;
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Console::{GetStdHandle, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, PostQuitMessage};

use crate::elements::Reader;
use crate::session::{Desktop, desktop};
use crate::view::Views;
use crate::wire::{Answer, Failure, Output, Pieces, Request, failure, kind, read_frame};

fn main() {
	let arguments: Vec<String> = std::env::args().skip(1).collect();
	let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
	// Places are pixels, whatever the scale of a screen.
	let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
	match arguments[..] {
		[] => match desktop() {
			Desktop::Here(_) => serve(standard(STD_INPUT_HANDLE), standard(STD_OUTPUT_HANDLE)),
			_ => bridge::serve(standard(STD_INPUT_HANDLE), standard(STD_OUTPUT_HANDLE)),
		},
		["permissions"] => {
			let _ = writeln!(standard(STD_OUTPUT_HANDLE), "{}", bridge::status_line());
		}
		["desktop", name] => {
			started();
			if let Ok((input, output)) = bridge::enter(name) {
				serve(input, output);
			}
		}
		["release"] => input::release_when_over(),
		_ => std::process::exit(2),
	}
}

/// A stream this process was started with.
fn standard(which: STD_HANDLE) -> File {
	let handle = unsafe { GetStdHandle(which) }.unwrap_or_default();
	if handle.is_invalid() {
		std::process::exit(2);
	}
	unsafe { File::from_raw_handle(handle.0) }
}

/// Tells Windows that this program has started: it shows a busy pointer until one asks for messages.
fn started() {
	unsafe {
		PostQuitMessage(0);
		let _ = GetMessageW(&mut MSG::default(), None, 0, 0);
	}
}

/// Answers what comes in on `input` until it ends.
fn serve(mut input: File, output: File) {
	let output = Output::start(output);
	let (ask, asked) = mpsc::channel();
	let views = Views::default();
	let desk = Desk {
		asked: Arc::new(Mutex::new(asked)),
		output: output.clone(),
		views: views.clone(),
	};
	person::watch();
	desk.start();
	output.send_fields(kind::HELLO, 0, wire::hello());
	take(&mut input, &ask, &views, &output);
	end_for_sure();
	views.end();
	// An action under way ends as it would have: with its menu closed, its keys released. What waits is dropped.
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

/// Does what is never kept waiting by other requests: giving one up, ending a stream, a viewer's hands. Nor does it keep
/// this thread waiting, which hears everybody: what takes a moment is answered later. Answers whether it was such a request.
fn at_once(id: u32, request: &Request, views: &Views, output: &Output) -> bool {
	let take_back = |id| {
		if turn::take_back(id) {
			output.send_fields(kind::FAILURE, id, turn::stopped().fields());
		}
	};
	let said = output.clone();
	match request.r#do.as_str() {
		"cancel" => {
			request.request.into_iter().for_each(take_back);
			reply(output, id, Ok(wire::Fields::new().into()));
		}
		"unview" => {
			// Its start may still wait, or be under way.
			request.stream.into_iter().for_each(take_back);
			views.stop(request, move || reply(&said, id, Ok(wire::Fields::new().into())));
		}
		"control" => views.control(request, move |answer| reply(&said, id, answer.map(Answer::from))),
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
fn take(input: &mut File, ask: &mpsc::Sender<(u32, Request)>, views: &Views, output: &Output) {
	let heard = end_in_silence();
	let mut pieces = Pieces::default();
	loop {
		let next = read_frame(input).and_then(|frame| pieces.take(frame));
		let _ = heard.send(());
		match next {
			Ok(Some(message)) => match message.kind {
				kind::REQUEST => match Request::read(&message.body) {
					Ok(request) => {
						if !at_once(message.id, &request, views, output) {
							turn::wait(message.id);
							let _ = ask.send((message.id, request));
						}
					}
					Err(failure) => reply(output, message.id, Err(failure)),
				},
				kind::INPUT => views.input(message.id, message.body),
				kind::FEEDBACK => views.feedback(message.id, &message.body),
				_ => {}
			},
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

/// How long the plugin may say nothing: one that uses the driver pings it more often. A connection can be gone without a
/// word when a network goes away; nothing is left running for it.
const SILENCE: Duration = Duration::from_secs(10 * 60);

/// Ends the process once nothing was heard for long; what is sent to the answer counts as heard. When that is gone the input
/// has ended: the process then ends in its own way.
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
	views: Views,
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
		let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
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
			let answer = answer(id, &request, &mut reader, &self.output, &self.views);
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
	system::need_desktop().map_err(|locked| {
		let typed = answer
			.as_ref()
			.err()
			.and_then(|failure| failure.more.get("typed").cloned());
		locked.with(typed.map(|typed| ("typed".to_owned(), typed)).into_iter().collect())
	})?;
	answer
}

/// What a request gets while the screen does not show the person's desktop: it is locked, or shows a prompt for an
/// administrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhileLocked {
	/// Its answer, as always: it says nothing of the screen.
	Answered,
	/// Its answer, marked `locked: true`: it only reads what the apps hold (pi-phone's fork; upstream refuses it). Windows
	/// may give no picture of a window then.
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

/// Whether a request is refused while the screen does not show the person's desktop.
fn refused_while_locked(asked: &str) -> bool {
	while_locked(asked) == WhileLocked::Refused
}

/// What was read, its refusal too, marked `locked: true` where the screen did not show the person's desktop meanwhile.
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

/// Answers a request: what it did or found.
fn answer(id: u32, request: &Request, reader: &mut Reader, output: &Output, views: &Views) -> Result<Answer, Failure> {
	if refused_while_locked(&request.r#do) {
		system::need_desktop()?;
	}
	match request.r#do.as_str() {
		"status" | "permissions" => Ok(system::status().into()),
		// What the viewers' pictures say when they were captured, by the same clock.
		"ping" => Ok(wire::fields(serde_json::json!({ "at": clock::micros(None) })).into()),
		"apps" => Ok(apps::apps(request)?.into()),
		"tree" => Ok(reader.tree(request)?.into()),
		"screenshot" => screenshot::screenshot(request),
		"press" => actions::press(reader, request),
		"type" => actions::type_text(reader, request),
		"key" => actions::key(reader, request),
		"click" => actions::click(reader, request),
		"scroll" => actions::scroll(reader, request),
		"close_menu" => actions::close_menu(reader, request),
		"view" => Ok(views.start(id, request, output)?.into()),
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

	// pi-phone's fork (PP-690): a locked screen still lets apps, elements and window pictures be read; what would act on
	// the computer stays refused.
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
		let refused = marked(Err(failure("failed", "Windows gave no picture of this window")), true);
		let refused = refused.err().unwrap().fields();
		assert_eq!(refused.get("locked"), Some(&serde_json::json!(true)));
		assert_eq!(refused.get("code"), Some(&serde_json::json!("failed")));
	}
}

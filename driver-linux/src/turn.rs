//! Which requests wait and which one runs, so that a caller who gives up is heard at once: a waiting request is taken
//! back, a running one stops before its next step. And so that an app that never answers holds up nobody else: the thread
//! that waits for it is given up, and another goes on with the next request.

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::wire::{Failure, failure};

struct Turns {
	waiting: Option<HashSet<u32>>,
	running: Option<(u32, Instant)>,
}

static TURNS: Mutex<Turns> = Mutex::new(Turns {
	waiting: None,
	running: None,
});

/// Whether the running request was taken back.
static OVER: AtomicBool = AtomicBool::new(false);

/// Which thread runs the requests: its number rises with each that is given up.
static THREAD: AtomicU64 = AtomicU64::new(0);

/// What a thread works for: the number it runs requests under, and the request.
#[derive(Clone, Copy, Default)]
pub struct Work {
	thread: u64,
	request: Option<u32>,
}

thread_local! {
	static OWN: Cell<Work> = const { Cell::new(Work { thread: 0, request: None }) };
}

/// What this thread works for now. (The Windows driver's helper threads use it; this copy keeps it to stay the same.)
#[cfg_attr(not(test), allow(dead_code))]
pub fn work() -> Work {
	OWN.get()
}

/// Makes this thread work for `work` too: it is over with it, whatever runs then.
#[cfg_attr(not(test), allow(dead_code))]
pub fn join(work: Work) {
	OWN.set(work);
}

/// Makes this thread the one that runs the requests from now on.
pub fn take_over() {
	OWN.set(Work {
		thread: THREAD.load(Ordering::Relaxed),
		request: None,
	});
}

/// Whether this thread was given up: another runs the requests, and nobody hears it any more.
pub fn is_given_up() -> bool {
	OWN.get().thread != THREAD.load(Ordering::Relaxed)
}

/// Gives up the thread whose request runs longer than `most`; answers that request, which nobody else answers then.
pub fn give_up(most: Duration) -> Option<u32> {
	let mut turns = TURNS.lock().unwrap();
	let (id, _) = turns.running.filter(|(_, since)| since.elapsed() > most)?;
	THREAD.fetch_add(1, Ordering::Relaxed);
	turns.running = None;
	OVER.store(false, Ordering::Relaxed);
	Some(id)
}

/// Whether a request runs now.
pub fn is_running() -> bool {
	TURNS.lock().unwrap().running.is_some()
}

/// Notes that request `id` waits.
pub fn wait(id: u32) {
	TURNS.lock().unwrap().waiting.get_or_insert_default().insert(id);
}

/// Starts request `id`; answers whether it is still wanted.
pub fn begin(id: u32) -> bool {
	let mut turns = TURNS.lock().unwrap();
	let wanted = turns.waiting.get_or_insert_default().remove(&id);
	turns.running = wanted.then(|| (id, Instant::now()));
	OWN.set(Work {
		request: wanted.then_some(id),
		..OWN.get()
	});
	OVER.store(false, Ordering::Relaxed);
	wanted
}

/// Notes that the running request has ended; answers whether this thread still has to answer it.
pub fn end() -> bool {
	let mut turns = TURNS.lock().unwrap();
	if is_given_up() {
		return false;
	}
	turns.running = None;
	OVER.store(false, Ordering::Relaxed);
	true
}

/// Takes request `id` back; answers whether it still waited: then nobody else answers it.
pub fn take_back(id: u32) -> bool {
	let mut turns = TURNS.lock().unwrap();
	if turns.running.is_some_and(|(running, _)| running == id) {
		OVER.store(true, Ordering::Relaxed);
	}
	turns.waiting.get_or_insert_default().remove(&id)
}

/// Whether what this thread works for is over: taken back, given up, or answered already.
pub fn is_over() -> bool {
	let own = OWN.get().request;
	let runs = || TURNS.lock().unwrap().running.map(|(id, _)| id);
	OVER.load(Ordering::Relaxed) || is_given_up() || own.is_some() && runs() != own
}

/// Fails once what this thread works for is over.
pub fn go_on() -> Result<(), Failure> {
	if is_over() { Err(stopped()) } else { Ok(()) }
}

/// The answer to a request that was taken back.
pub fn stopped() -> Failure {
	failure("stopped", "stopped: whoever asked gave up")
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The tests share what one driver has once.
	static ALONE: Mutex<()> = Mutex::new(());

	#[test]
	fn a_request_that_runs_too_long_loses_its_thread() {
		let _alone = ALONE.lock().unwrap();
		take_over();
		wait(7);
		assert!(begin(7));
		assert_eq!(give_up(Duration::from_secs(60)), None);
		assert_eq!(give_up(Duration::ZERO), Some(7));
		assert!(is_given_up());
		assert_eq!(go_on().unwrap_err().code, "stopped");
		assert!(!end());
		take_over();
		assert!(go_on().is_ok());
		assert!(!is_running());
	}

	#[test]
	fn who_helps_with_a_request_is_over_with_it_though_another_runs() {
		let _alone = ALONE.lock().unwrap();
		take_over();
		wait(8);
		wait(9);
		assert!(begin(8));
		let work = work();
		let helper = |work| {
			let helps = std::thread::spawn(move || {
				join(work);
				go_on().is_ok()
			});
			helps.join().unwrap()
		};
		assert!(helper(work));
		assert!(end());
		assert!(!helper(work));
		assert!(begin(9));
		assert!(!helper(work));
		assert!(go_on().is_ok());
		assert!(end());
	}

	#[test]
	fn a_waiting_request_is_taken_back_and_a_running_one_stops() {
		let _alone = ALONE.lock().unwrap();
		take_over();
		wait(1);
		wait(2);
		assert!(begin(1));
		assert!(take_back(2));
		assert!(go_on().is_ok());
		assert!(!take_back(1));
		assert_eq!(go_on().unwrap_err().code, "stopped");
		end();
		assert!(!begin(2));
		assert!(go_on().is_ok());
		// One that is over already is no longer anybody's.
		assert!(!take_back(1));
		end();
	}
}

//! The person at this computer: when they last used its mouse or keyboard. X tells when the last input of all came (the
//! screen saver extension); what this driver sent itself (XTest) is told apart by when it was sent.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::x11;

/// For how long after their last input the person counts as using the computer.
const RESTS: Duration = Duration::from_secs(1);

/// How long after this driver sent something the server may still count it as the last input.
const ABOUT: Duration = Duration::from_millis(200);

struct Seen {
	/// When this driver last sent input.
	sent: Option<Instant>,
	/// When the person's last input came, as far as was seen.
	theirs: Option<Instant>,
}

static SEEN: Mutex<Seen> = Mutex::new(Seen {
	sent: None,
	theirs: None,
});

/// Notes that this driver sent input now.
pub fn sent() {
	SEEN.lock().unwrap().sent = Some(Instant::now());
}

/// How long ago the person last used the computer; very long where nothing of theirs was seen, or X does not tell.
pub fn idle() -> Duration {
	let Some(idle) = x11::x().ok().and_then(|x| x.idle_ms()) else {
		return Duration::MAX;
	};
	let now = Instant::now();
	let last = now.checked_sub(Duration::from_millis(idle.into()));
	let mut seen = SEEN.lock().unwrap();
	if let Some(last) = last
		&& is_theirs(last, seen.sent)
	{
		seen.theirs = Some(seen.theirs.map_or(last, |theirs| theirs.max(last)));
	}
	seen.theirs.map_or(Duration::MAX, |theirs| now.duration_since(theirs))
}

/// Whether input that came at `last` was the person's: it came well after the driver last sent something.
fn is_theirs(last: Instant, sent: Option<Instant>) -> bool {
	sent.is_none_or(|sent| last > sent + ABOUT)
}

/// Whether the person uses the computer now: until a second after their last input.
pub fn uses() -> bool {
	idle() < RESTS
}

/// Whether the person's input can be told at all.
pub fn is_noticed() -> bool {
	x11::x().ok().and_then(|x| x.idle_ms()).is_some()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn input_right_after_the_drivers_own_is_the_drivers() {
		let now = Instant::now();
		assert!(is_theirs(now, None));
		assert!(!is_theirs(now, Some(now)));
		assert!(!is_theirs(now + Duration::from_millis(150), Some(now)));
		assert!(is_theirs(now + Duration::from_millis(500), Some(now)));
	}
}

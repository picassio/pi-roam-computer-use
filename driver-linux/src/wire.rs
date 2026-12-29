//! What goes over the driver's streams, both ways: the binary frames of `docs/protocol.md`. The same as the Windows
//! driver's `wire.rs` but for the version and the system.
//!
//!   u32 length of what follows, little endian | u8 kind, its high bit set while more of the message follows |
//!   u32 id of the request or stream | the body
//!
//! A long message goes in pieces, and a short one never waits for the rest of a long one. Logs go to stderr alone.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};

/// The protocol's version, in the first message.
pub const PROTOCOL: u32 = 2;

/// The driver's version, the tag of its release: a new one for every change of the driver. pi-phone's own driver: no
/// upstream tag, so no `-pp.<n>`.
pub const DRIVER: &str = "driver-linux-v1";

/// What `system` says in the first message and in `status`.
pub const SYSTEM: &str = "linux";

/// The kinds of messages. Those of the live view are not sent on Linux yet.
#[allow(dead_code)]
pub mod kind {
	pub const HELLO: u8 = 1;
	pub const REQUEST: u8 = 2;
	pub const ANSWER: u8 = 3;
	pub const FAILURE: u8 = 4;
	/// A picture's bytes, sent before the answer that describes it.
	pub const BYTES: u8 = 5;
	pub const EVENT: u8 = 6;
	pub const VIDEO: u8 = 7;
	pub const STILL: u8 = 8;
	pub const INPUT: u8 = 9;
	pub const FEEDBACK: u8 = 10;
}

/// The most a frame carries, and the size of a long message's pieces.
const FRAME_MAX: usize = 1 << 20;
const PIECE: usize = 64 << 10;
const MORE: u8 = 0x80;

/// JSON fields of an answer.
pub type Fields = Map<String, Value>;

/// The fields of a JSON object written with `json!`.
pub fn fields(value: Value) -> Fields {
	match value {
		Value::Object(fields) => fields,
		_ => Fields::new(),
	}
}

/// A request: `do` and the fields its action takes.
#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase", default)]
pub struct Request {
	pub r#do: String,
	/// An app: its id, its name or its process id.
	pub app: Option<String>,
	/// A window: its number, also as text, or a part of its title.
	#[serde(deserialize_with = "text_or_number")]
	pub window: Option<String>,
	/// An element: a reference from an earlier answer, or its label and role.
	pub r#ref: Option<String>,
	pub label: Option<String>,
	pub role: Option<String>,
	/// A point in the window, in its points.
	pub x: Option<f64>,
	pub y: Option<f64>,
	pub text: Option<String>,
	pub replace: bool,
	/// A key with its modifiers: `ctrl+shift+s`.
	pub key: Option<String>,
	/// An item of the menu bar: `File > Save`.
	pub menu: Option<String>,
	pub button: Option<String>,
	pub count: Option<u32>,
	pub dx: Option<f64>,
	pub dy: Option<f64>,
	pub limit: Option<usize>,
	pub offscreen: bool,
	/// What comes back with an action: `changes` or `screenshot`.
	pub see: Option<String>,
	/// The longest edge of a picture, in pixels.
	pub size: Option<u32>,
	/// The part of a window a picture shows, in the window's points: x, y, width, height.
	pub region: Option<Vec<f64>>,
	/// Opens an element's context menu instead of pressing it.
	pub context_menu: bool,
	/// The item to take of the menu an action opens: `Green`, `Font > Bold`.
	pub choose: Option<String>,
	/// The caller accepts what the person at the computer notices.
	pub may_disturb: bool,
	/// The live view: which screen, the codecs in order of preference, the largest picture, the stream to end.
	pub display: Option<u32>,
	pub codecs: Vec<String>,
	pub width: Option<u32>,
	pub height: Option<u32>,
	pub stream: Option<u32>,
	/// The viewer's hands: on or off.
	pub on: bool,
	/// The request to take back.
	pub request: Option<u32>,
}

/// What names a window: a text, or a number.
fn text_or_number<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<String>, D::Error> {
	match Value::deserialize(from)? {
		Value::Null => Ok(None),
		Value::String(text) => Ok(Some(text)),
		Value::Number(number) if number.is_i64() || number.is_u64() => Ok(Some(number.to_string())),
		_ => Err(serde::de::Error::custom(
			"a window is its number or a part of its title",
		)),
	}
}

/// The most points a request may scroll by, and the largest place it may name.
const MOST_SCROLL: f64 = 10_000.0;
const MOST_PLACE: f64 = 100_000.0;

impl Request {
	/// The request in `body`; refused when it is none, or a number in it is out of all bounds.
	pub fn read(body: &[u8]) -> Result<Self, Failure> {
		let request: Self = serde_json::from_slice(body).map_err(|error| failure("bad_request", error.to_string()))?;
		let fits = |number: f64, most: f64| number.is_finite() && number.abs() <= most;
		let scrolls = [request.dx, request.dy]
			.into_iter()
			.flatten()
			.all(|by| fits(by, MOST_SCROLL));
		let region = request.region.iter().flatten().copied();
		let places = [request.x, request.y]
			.into_iter()
			.flatten()
			.chain(region)
			.all(|at| fits(at, MOST_PLACE));
		if scrolls && places {
			Ok(request)
		} else {
			Err(failure("bad_request", "a number is out of bounds"))
		}
	}

	/// Whether the request names an element.
	pub fn names_element(&self) -> bool {
		self.r#ref.is_some() || self.label.is_some() || self.role.is_some()
	}
}

/// An answer: its fields, and the bytes of its picture.
pub struct Answer {
	pub fields: Fields,
	pub bytes: Option<Vec<u8>>,
}

impl From<Fields> for Answer {
	fn from(fields: Fields) -> Self {
		Answer { fields, bytes: None }
	}
}

/// Why a request was refused: a code for programs, words for a reader, and more fields where they help.
#[derive(Debug)]
pub struct Failure {
	pub code: &'static str,
	pub message: String,
	pub more: Fields,
}

/// A refusal without further fields.
pub fn failure(code: &'static str, message: impl Into<String>) -> Failure {
	Failure {
		code,
		message: message.into(),
		more: Fields::new(),
	}
}

impl Failure {
	/// The failure with `more` fields.
	pub fn with(mut self, mut more: Fields) -> Self {
		self.more.append(&mut more);
		self
	}

	pub fn fields(mut self) -> Fields {
		self.more.insert("code".into(), json!(self.code));
		self.more.insert("message".into(), json!(self.message));
		self.more
	}
}

struct Message {
	kind: u8,
	id: u32,
	body: Vec<u8>,
	sent: usize,
}

#[derive(Default)]
struct Waiting {
	messages: Mutex<Vec<Message>>,
	changed: Condvar,
	/// A message has been sent whole.
	gone: Condvar,
	/// Nobody reads any more: what is sent is dropped.
	over: AtomicBool,
}

/// Sends messages: a thread of its own writes them piece by piece, the shortest message's pieces first.
#[derive(Clone, Default)]
pub struct Output(Arc<Waiting>);

impl Output {
	/// Starts writing to `to`. Once nobody reads there any more nothing is written: the input ends then too.
	pub fn start(to: impl Write + Send + 'static) -> Self {
		let output = Output::default();
		let own = output.clone();
		std::thread::spawn(move || {
			let mut to = to;
			loop {
				if to.write_all(&own.next()).and_then(|()| to.flush()).is_err() {
					own.0.over.store(true, Ordering::Relaxed);
					own.0.messages.lock().unwrap().clear();
					return;
				}
			}
		});
		output
	}

	pub fn send(&self, kind: u8, id: u32, body: Vec<u8>) {
		if self.0.over.load(Ordering::Relaxed) {
			return;
		}
		self.0.messages.lock().unwrap().push(Message {
			kind,
			id,
			body,
			sent: 0,
		});
		self.0.changed.notify_one();
	}

	pub fn send_fields(&self, kind: u8, id: u32, fields: Fields) {
		self.send(kind, id, Value::Object(fields).to_string().into_bytes());
	}

	/// Drops the pictures of stream `id` that wait, and returns once none is on its way any more. For the live view.
	#[cfg_attr(not(test), allow(dead_code))]
	pub fn forget(&self, id: u32) {
		let picture = |message: &Message| matches!(message.kind, kind::VIDEO | kind::STILL) && message.id == id;
		let mut messages = self.0.messages.lock().unwrap();
		// One begun has to be finished, or what follows could not be read.
		messages.retain(|message| message.sent > 0 || !picture(message));
		let begun = |messages: &mut Vec<Message>| messages.iter().any(picture) && !self.0.over.load(Ordering::Relaxed);
		drop(self.0.gone.wait_timeout_while(messages, Duration::from_secs(5), begun));
	}

	/// The next frame. Messages of one kind and id keep their order: only the first of each may go.
	fn next(&self) -> Vec<u8> {
		let mut messages = self.0.messages.lock().unwrap();
		while messages.is_empty() {
			messages = self.0.changed.wait(messages).unwrap();
		}
		let mut lanes = HashSet::new();
		let first = (0..messages.len())
			.filter(|&at| lanes.insert(lane(&messages[at])))
			.min_by_key(|&at| messages[at].body.len() - messages[at].sent)
			.unwrap();
		let message = &mut messages[first];
		let end = (message.sent + PIECE).min(message.body.len());
		let last = end == message.body.len();
		let kind = if last { message.kind } else { message.kind | MORE };
		let bytes = frame(kind, message.id, &message.body[message.sent..end]);
		message.sent = end;
		if last {
			messages.remove(first);
			self.0.gone.notify_all();
		}
		bytes
	}
}

/// What the first message says.
pub fn hello() -> Fields {
	fields(json!({ "protocol": PROTOCOL, "version": DRIVER, "system": SYSTEM, "pid": std::process::id() }))
}

/// What must stay in order: a request's picture before its answer, and a stream's video, stills and events each by
/// themselves, so that a still never holds up video.
fn lane(message: &Message) -> (u8, u32) {
	match message.kind {
		kind::BYTES | kind::ANSWER | kind::FAILURE => (kind::ANSWER, message.id),
		kind => (kind, message.id),
	}
}

/// One frame's bytes.
pub fn frame(kind: u8, id: u32, body: &[u8]) -> Vec<u8> {
	let mut bytes = Vec::with_capacity(body.len() + 9);
	bytes.extend_from_slice(&(body.len() as u32 + 5).to_le_bytes());
	bytes.push(kind);
	bytes.extend_from_slice(&id.to_le_bytes());
	bytes.extend_from_slice(body);
	bytes
}

/// A frame as it came: its kind, its id and its body.
pub struct Frame {
	pub kind: u8,
	pub id: u32,
	pub body: Vec<u8>,
}

/// The most a message to the driver may be, its pieces together.
const MESSAGE_MAX: usize = 1 << 20;

/// Puts messages that come in pieces back together.
#[derive(Default)]
pub struct Pieces(HashMap<(u8, u32), Vec<u8>>);

impl Pieces {
	/// Takes a frame; answers the message it completes. An error for one without end: the input is broken.
	pub fn take(&mut self, frame: Frame) -> io::Result<Option<Frame>> {
		let (kind, id) = (frame.kind & !MORE, frame.id);
		let last = frame.kind & MORE == 0;
		if last && !self.0.contains_key(&(kind, id)) {
			return Ok(Some(frame));
		}
		let whole = self.0.entry((kind, id)).or_default();
		whole.extend_from_slice(&frame.body);
		if whole.len() > MESSAGE_MAX || self.0.len() > 64 {
			return Err(io::Error::new(io::ErrorKind::InvalidData, "a message without end"));
		}
		Ok(last.then(|| Frame {
			kind,
			id,
			body: self.0.remove(&(kind, id)).unwrap_or_default(),
		}))
	}
}

/// Reads the next frame; an error once the input ended or broke the protocol.
pub fn read_frame(from: &mut impl Read) -> io::Result<Frame> {
	let mut head = [0; 4];
	from.read_exact(&mut head)?;
	let length = u32::from_le_bytes(head) as usize;
	if !(5..=FRAME_MAX).contains(&length) {
		return Err(io::Error::new(
			io::ErrorKind::InvalidData,
			format!("a frame of {length} bytes"),
		));
	}
	let mut bytes = vec![0; length];
	from.read_exact(&mut bytes)?;
	let id = u32::from_le_bytes(bytes[1..5].try_into().unwrap());
	Ok(Frame {
		kind: bytes[0],
		id,
		body: bytes.split_off(5),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_frame_reads_back() {
		let bytes = frame(kind::REQUEST, 7, b"{}");
		assert_eq!(bytes, [7, 0, 0, 0, 2, 7, 0, 0, 0, b'{', b'}']);
		let read = read_frame(&mut &bytes[..]).unwrap();
		assert_eq!(
			(read.kind, read.id, read.body.as_slice()),
			(kind::REQUEST, 7, &b"{}"[..])
		);
	}

	#[test]
	fn a_frame_out_of_bounds_ends_the_input() {
		assert!(read_frame(&mut &[4, 0, 0, 0, 1, 1, 1, 1][..]).is_err());
		assert!(read_frame(&mut &[0, 0, 0, 1][..]).is_err());
	}

	#[test]
	fn a_message_in_pieces_is_put_together_up_to_a_bound() {
		let mut pieces = Pieces::default();
		let piece = |kind, body: &[u8]| Frame {
			kind,
			id: 1,
			body: body.to_vec(),
		};
		assert!(pieces.take(piece(kind::REQUEST | MORE, b"{\"do\":")).unwrap().is_none());
		assert!(pieces.take(piece(kind::INPUT, b"x")).unwrap().is_some());
		let whole = pieces.take(piece(kind::REQUEST, b"\"ping\"}")).unwrap().unwrap();
		assert_eq!(Request::read(&whole.body).unwrap().r#do, "ping");
		let long = vec![0; PIECE];
		let ends = (0..17).any(|_| pieces.take(piece(kind::REQUEST | MORE, &long)).is_err());
		assert!(ends);
	}

	#[test]
	fn a_window_is_named_by_text_or_number() {
		let named = |body: &str| Request::read(body.as_bytes()).map(|request| request.window);
		assert_eq!(
			named(r#"{"do":"tree","window":66374}"#).unwrap().as_deref(),
			Some("66374")
		);
		assert_eq!(
			named(r#"{"do":"tree","window":"Notes"}"#).unwrap().as_deref(),
			Some("Notes")
		);
		assert_eq!(named(r#"{"do":"tree"}"#).unwrap(), None);
		assert_eq!(named(r#"{"do":"tree","window":[1]}"#).unwrap_err().code, "bad_request");
	}

	#[test]
	fn numbers_out_of_bounds_are_refused() {
		let refused = |body: &str| Request::read(body.as_bytes()).err().map(|failure| failure.code);
		assert_eq!(refused(r#"{"do":"scroll","dy":10001}"#), Some("bad_request"));
		assert_eq!(refused(r#"{"do":"click","x":1e300,"y":0}"#), Some("bad_request"));
		assert_eq!(
			refused(r#"{"do":"screenshot","region":[0,0,1,1e9]}"#),
			Some("bad_request")
		);
		assert_eq!(refused(r#"{"do":"view","display":-1}"#), Some("bad_request"));
		assert_eq!(refused(r#"{"do":"scroll","dy":-10000,"x":100000}"#), None);
	}

	#[test]
	fn a_short_message_overtakes_a_long_one() {
		let output = Output::default();
		output.send(kind::VIDEO, 1, vec![1; PIECE * 2]);
		assert_eq!(output.next()[4], kind::VIDEO | MORE);
		output.send(kind::EVENT, 1, vec![2; 3]);
		assert_eq!(output.next()[4], kind::EVENT);
		assert_eq!(output.next()[4], kind::VIDEO);
	}

	#[test]
	fn pictures_that_wait_are_dropped_but_one_begun_is_finished() {
		let output = Output::default();
		for id in [1, 2] {
			output.send(kind::VIDEO, id, vec![1; PIECE + id as usize]);
			output.send(kind::VIDEO, id, vec![2; 8]);
		}
		assert_eq!(output.next()[4..6], [kind::VIDEO | MORE, 1]);
		let writer = output.clone();
		let finished = std::thread::spawn(move || writer.next()[4..6].to_vec());
		output.forget(1);
		assert_eq!(finished.join().unwrap(), [kind::VIDEO, 1]);
		let left: Vec<u32> = output
			.0
			.messages
			.lock()
			.unwrap()
			.iter()
			.map(|message| message.id)
			.collect();
		assert_eq!(left, [2, 2]);
	}

	#[test]
	fn a_picture_goes_before_the_answer_that_describes_it() {
		let output = Output::default();
		output.send(kind::BYTES, 1, vec![1; PIECE + 1]);
		output.send(kind::ANSWER, 1, vec![2]);
		assert_eq!(output.next()[4], kind::BYTES | MORE);
		assert_eq!(output.next()[4], kind::BYTES);
		assert_eq!(output.next()[4], kind::ANSWER);
	}
}

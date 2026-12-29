//! The apps' accessibility (AT-SPI): what each element of a window is and says, and what it offers to do, asked of the app
//! over the accessibility bus (D-Bus). An element is its app's bus name and an object path: the same for as long as it
//! lives. Every question waits a few seconds at most: an app that hangs holds up only what was asked of it.

use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use zbus::blocking::Connection;
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type, Value};

use crate::desktop::Desktop;
use crate::wire::{Failure, failure};
use crate::x11;

/// How long an app may take to answer one question.
const ANSWER: Duration = Duration::from_secs(8);

pub const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
pub const COMPONENT: &str = "org.a11y.atspi.Component";
pub const ACTION: &str = "org.a11y.atspi.Action";
pub const TEXT: &str = "org.a11y.atspi.Text";
pub const EDITABLE_TEXT: &str = "org.a11y.atspi.EditableText";
pub const VALUE: &str = "org.a11y.atspi.Value";
pub const SELECTION: &str = "org.a11y.atspi.Selection";

const NULL: &str = "/org/a11y/atspi/null";

/// An element: its app's name on the bus and its object there.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Node {
	pub bus: String,
	pub path: String,
}

impl Node {
	fn from_pair((bus, path): (String, OwnedObjectPath)) -> Option<Node> {
		let path = path.as_str().to_owned();
		(path != NULL && !bus.is_empty()).then_some(Node { bus, path })
	}

	/// The registry's root: its children are the apps.
	pub fn root() -> Node {
		Node {
			bus: "org.a11y.atspi.Registry".to_owned(),
			path: "/org/a11y/atspi/accessible/root".to_owned(),
		}
	}
}

/// States, by their place in AT-SPI's two words of bits.
pub mod state {
	pub const ACTIVE: u32 = 1;
	pub const CHECKED: u32 = 4;
	pub const COLLAPSED: u32 = 5;
	pub const EDITABLE: u32 = 7;
	pub const ENABLED: u32 = 8;
	pub const EXPANDABLE: u32 = 9;
	pub const EXPANDED: u32 = 10;
	pub const FOCUSABLE: u32 = 11;
	pub const FOCUSED: u32 = 12;
	pub const HORIZONTAL: u32 = 14;
	pub const ICONIFIED: u32 = 15;
	pub const MULTI_LINE: u32 = 17;
	pub const PRESSED: u32 = 20;
	pub const SELECTED: u32 = 23;
	pub const SENSITIVE: u32 = 24;
	pub const SHOWING: u32 = 25;
	pub const SINGLE_LINE: u32 = 26;
	pub const VERTICAL: u32 = 29;
	pub const VISIBLE: u32 = 30;
	pub const INDETERMINATE: u32 = 32;
	pub const CHECKABLE: u32 = 41;
	pub const HAS_POPUP: u32 = 42;
	pub const READ_ONLY: u32 = 43;
}

/// The states of an element.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct States(pub u64);

impl States {
	pub fn from_words(words: &[u32]) -> States {
		let low = u64::from(words.first().copied().unwrap_or(0));
		let high = u64::from(words.get(1).copied().unwrap_or(0));
		States(low | high << 32)
	}

	pub fn has(&self, state: u32) -> bool {
		state < 64 && self.0 >> state & 1 == 1
	}
}

/// The relation of an element to the one that labels it.
const LABELLED_BY: u32 = 2;

/// The connection to the accessibility bus, made where there is none yet.
static BUS: Mutex<Option<Connection>> = Mutex::new(None);

/// The accessibility bus.
pub fn bus() -> Result<Connection, Failure> {
	let mut current = BUS.lock().unwrap();
	if let Some(bus) = current.as_ref() {
		return Ok(bus.clone());
	}
	let x = x11::x()?;
	let address = address(&x.desktop).or_else(|| x.accessibility_bus()).ok_or_else(|| {
		failure(
			"unsupported",
			"the desktop has no accessibility bus (AT-SPI): install at-spi2-core, and run the desktop with a session bus",
		)
	})?;
	let made = connect(&address).map_err(|error| {
		failure(
			"unsupported",
			format!("the accessibility bus at {address} can't be reached: {error}"),
		)
	})?;
	*current = Some(made.clone());
	Ok(made)
}

/// Forgets the accessibility bus after it broke: the next question connects again.
pub fn reset() {
	*BUS.lock().unwrap() = None;
}

fn connect(address: &str) -> zbus::Result<Connection> {
	zbus::blocking::connection::Builder::address(address)?
		.method_timeout(ANSWER)
		.build()
}

/// The accessibility bus's address: where the desktop says, or as its session bus tells.
fn address(desktop: &Desktop) -> Option<String> {
	if let Some(address) = &desktop.accessibility_bus {
		return Some(address.clone());
	}
	let session = session(desktop).ok()?;
	let reply = session
		.call_method(
			Some("org.a11y.Bus"),
			"/org/a11y/bus",
			Some("org.a11y.Bus"),
			"GetAddress",
			&(),
		)
		.ok()?;
	reply.body().deserialize::<String>().ok()
}

/// The desktop's session bus.
pub fn session(desktop: &Desktop) -> zbus::Result<Connection> {
	let address = desktop
		.session_bus
		.as_deref()
		.ok_or_else(|| zbus::Error::Address("the desktop has no session bus".to_owned()))?;
	zbus::blocking::connection::Builder::address(address)?
		.method_timeout(Duration::from_secs(3))
		.build()
}

/// What went wrong asking an app, for a reader; a bus that is gone is forgotten.
pub fn broke(error: zbus::Error) -> Failure {
	if matches!(error, zbus::Error::InputOutput(_) | zbus::Error::Address(_)) {
		reset();
	}
	failure("failed", format!("the app's accessibility: {error}"))
}

/// Asks `node` `method` of `interface` and reads the answer.
pub fn call<B, R>(bus: &Connection, node: &Node, interface: &str, method: &str, body: &B) -> zbus::Result<R>
where
	B: Serialize + DynamicType,
	R: DeserializeOwned + Type,
{
	let reply = bus.call_method(
		Some(node.bus.as_str()),
		node.path.as_str(),
		Some(interface),
		method,
		body,
	)?;
	reply.body().deserialize::<R>()
}

/// A property of `node`.
pub fn property(bus: &Connection, node: &Node, interface: &str, name: &str) -> zbus::Result<OwnedValue> {
	call(
		bus,
		node,
		"org.freedesktop.DBus.Properties",
		"Get",
		&(interface, name),
	)
}

/// Sets a property of `node`.
pub fn set_property(bus: &Connection, node: &Node, interface: &str, name: &str, value: Value<'_>) -> zbus::Result<()> {
	call(
		bus,
		node,
		"org.freedesktop.DBus.Properties",
		"Set",
		&(interface, name, value),
	)
}

pub fn text_property(bus: &Connection, node: &Node, interface: &str, name: &str) -> String {
	property(bus, node, interface, name)
		.ok()
		.and_then(|value| String::try_from(value).ok())
		.unwrap_or_default()
}

pub fn number_property(bus: &Connection, node: &Node, interface: &str, name: &str) -> Option<f64> {
	let value = property(bus, node, interface, name).ok()?;
	match &*value {
		Value::F64(number) => Some(*number),
		Value::I32(number) => Some(f64::from(*number)),
		Value::U32(number) => Some(f64::from(*number)),
		Value::I64(number) => Some(*number as f64),
		_ => None,
	}
}

pub fn name(bus: &Connection, node: &Node) -> String {
	text_property(bus, node, ACCESSIBLE, "Name")
}

pub fn description(bus: &Connection, node: &Node) -> String {
	text_property(bus, node, ACCESSIBLE, "Description")
}

pub fn role_name(bus: &Connection, node: &Node) -> zbus::Result<String> {
	call(bus, node, ACCESSIBLE, "GetRoleName", &())
}

pub fn states(bus: &Connection, node: &Node) -> zbus::Result<States> {
	let words: Vec<u32> = call(bus, node, ACCESSIBLE, "GetState", &())?;
	Ok(States::from_words(&words))
}

pub fn interfaces(bus: &Connection, node: &Node) -> Vec<String> {
	call(bus, node, ACCESSIBLE, "GetInterfaces", &()).unwrap_or_default()
}

pub fn children(bus: &Connection, node: &Node) -> zbus::Result<Vec<Node>> {
	let pairs: Vec<(String, OwnedObjectPath)> = call(bus, node, ACCESSIBLE, "GetChildren", &())?;
	Ok(pairs.into_iter().filter_map(Node::from_pair).collect())
}

pub fn parent(bus: &Connection, node: &Node) -> Option<Node> {
	let value = property(bus, node, ACCESSIBLE, "Parent").ok()?;
	let pair = <(String, OwnedObjectPath)>::try_from(value).ok()?;
	Node::from_pair(pair)
}

pub fn index_in_parent(bus: &Connection, node: &Node) -> Option<i32> {
	call(bus, node, ACCESSIBLE, "GetIndexInParent", &()).ok()
}

/// The elements that label `node`.
pub fn labelled_by(bus: &Connection, node: &Node) -> Vec<Node> {
	let relations: Vec<(u32, Vec<(String, OwnedObjectPath)>)> =
		call(bus, node, ACCESSIBLE, "GetRelationSet", &()).unwrap_or_default();
	relations
		.into_iter()
		.filter(|(kind, _)| *kind == LABELLED_BY)
		.flat_map(|(_, targets)| targets.into_iter().filter_map(Node::from_pair))
		.collect()
}

/// Where `node` is on the screen: x, y, width, height in pixels.
pub fn extents(bus: &Connection, node: &Node) -> Option<(i32, i32, i32, i32)> {
	// 0: the screen's places.
	call(bus, node, COMPONENT, "GetExtents", &(0u32,)).ok()
}

/// Gives `node` the keyboard's focus in its window. GTK brings the window to the front with it: only where the caller
/// accepts that.
pub fn grab_focus(bus: &Connection, node: &Node) -> zbus::Result<bool> {
	call(bus, node, COMPONENT, "GrabFocus", &())
}

/// The names of what `node` offers to do, in its order.
pub fn actions(bus: &Connection, node: &Node) -> Vec<String> {
	let actions: Vec<(String, String, String)> = call(bus, node, ACTION, "GetActions", &()).unwrap_or_default();
	actions.into_iter().map(|(name, _, _)| name).collect()
}

pub fn do_action(bus: &Connection, node: &Node, index: i32) -> zbus::Result<bool> {
	call(bus, node, ACTION, "DoAction", &(index,))
}

/// All the text of `node`, its beginning where it is long, and its length in characters.
pub fn text(bus: &Connection, node: &Node, most: i32) -> Option<(String, usize)> {
	let count = number_property(bus, node, TEXT, "CharacterCount")? as i32;
	let text: String = call(bus, node, TEXT, "GetText", &(0i32, count.min(most))).ok()?;
	Some((text, count.max(0) as usize))
}

pub fn caret(bus: &Connection, node: &Node) -> Option<i32> {
	number_property(bus, node, TEXT, "CaretOffset").map(|offset| offset as i32)
}

pub fn set_caret(bus: &Connection, node: &Node, at: i32) -> zbus::Result<bool> {
	call(bus, node, TEXT, "SetCaretOffset", &(at,))
}

/// What is selected of `node`'s text: its first character and the one after its last; nothing where none is.
pub fn selection(bus: &Connection, node: &Node) -> Option<(i32, i32)> {
	let count: i32 = call(bus, node, TEXT, "GetNSelections", &()).ok()?;
	if count < 1 {
		return None;
	}
	let (start, end): (i32, i32) = call(bus, node, TEXT, "GetSelection", &(0i32,)).ok()?;
	(end > start).then_some((start, end))
}

/// Selects characters `start` to before `end` of `node`'s text.
pub fn select_text(bus: &Connection, node: &Node, start: i32, end: i32) -> zbus::Result<bool> {
	if call::<_, bool>(bus, node, TEXT, "SetSelection", &(0i32, start, end)).unwrap_or(false) {
		return Ok(true);
	}
	call(bus, node, TEXT, "AddSelection", &(start, end))
}

pub fn delete_text(bus: &Connection, node: &Node, start: i32, end: i32) -> zbus::Result<bool> {
	call(bus, node, EDITABLE_TEXT, "DeleteText", &(start, end))
}

pub fn set_text(bus: &Connection, node: &Node, text: &str) -> zbus::Result<bool> {
	call(bus, node, EDITABLE_TEXT, "SetTextContents", &(text,))
}

pub fn insert_text(bus: &Connection, node: &Node, at: i32, text: &str) -> zbus::Result<bool> {
	// The length is in bytes, as GTK and Qt take it.
	call(bus, node, EDITABLE_TEXT, "InsertText", &(at, text, text.len() as i32))
}

pub fn value(bus: &Connection, node: &Node) -> Option<f64> {
	number_property(bus, node, VALUE, "CurrentValue")
}

pub fn value_bounds(bus: &Connection, node: &Node) -> Option<(f64, f64)> {
	Some((
		number_property(bus, node, VALUE, "MinimumValue")?,
		number_property(bus, node, VALUE, "MaximumValue")?,
	))
}

pub fn set_value(bus: &Connection, node: &Node, value: f64) -> zbus::Result<()> {
	set_property(bus, node, VALUE, "CurrentValue", Value::F64(value))
}

pub fn select_child(bus: &Connection, node: &Node, index: i32) -> zbus::Result<bool> {
	call(bus, node, SELECTION, "SelectChild", &(index,))
}

/// The process of the app on bus name `name`.
pub fn pid_of(bus: &Connection, name: &str) -> Option<u32> {
	let reply = bus
		.call_method(
			Some("org.freedesktop.DBus"),
			"/org/freedesktop/DBus",
			Some("org.freedesktop.DBus"),
			"GetConnectionUnixProcessID",
			&(name,),
		)
		.ok()?;
	reply.body().deserialize::<u32>().ok()
}

/// The apps the accessibility bus knows, each with its process.
pub fn apps(bus: &Connection) -> Result<Vec<(Node, u32)>, Failure> {
	let apps = children(bus, &Node::root()).map_err(broke)?;
	Ok(apps
		.into_iter()
		.filter_map(|app| pid_of(bus, &app.bus).map(|pid| (app, pid)))
		.collect())
}

/// Whether apps that ask first are told to show their accessibility (Qt, Chromium, Electron); GTK always shows it.
pub fn enabled(desktop: &Desktop) -> Option<bool> {
	let session = session(desktop).ok()?;
	let reply = session
		.call_method(
			Some("org.a11y.Bus"),
			"/org/a11y/bus",
			Some("org.freedesktop.DBus.Properties"),
			"Get",
			&("org.a11y.Status", "IsEnabled"),
		)
		.ok()?;
	let value: OwnedValue = reply.body().deserialize().ok()?;
	bool::try_from(value).ok()
}

/// Tells apps that ask first to show their accessibility from now on.
pub fn enable(desktop: &Desktop) -> zbus::Result<()> {
	let session = session(desktop)?;
	session.call_method(
		Some("org.a11y.Bus"),
		"/org/a11y/bus",
		Some("org.freedesktop.DBus.Properties"),
		"Set",
		&("org.a11y.Status", "IsEnabled", Value::Bool(true)),
	)?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn states_are_read_from_two_words() {
		let states = States::from_words(&[1 << state::FOCUSED | 1 << state::SHOWING, 1 << (state::READ_ONLY - 32)]);
		assert!(states.has(state::FOCUSED));
		assert!(states.has(state::SHOWING));
		assert!(states.has(state::READ_ONLY));
		assert!(!states.has(state::CHECKED));
		assert!(!States::from_words(&[]).has(state::ENABLED));
	}

	#[test]
	fn the_null_element_is_none() {
		let null = ("org.a11y.atspi.Registry".to_owned(), OwnedObjectPath::try_from(NULL).unwrap());
		assert_eq!(Node::from_pair(null), None);
		let some = (":1.5".to_owned(), OwnedObjectPath::try_from("/org/a11y/atspi/accessible/12").unwrap());
		assert_eq!(Node::from_pair(some).map(|node| node.path).as_deref(), Some("/org/a11y/atspi/accessible/12"));
	}
}

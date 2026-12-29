//! The elements of a window, from the app's accessibility (AT-SPI): read in one bounded walk, named by short references
//! that stay the same while the element lives, found by label and role. Roles are named as on macOS, as the Windows driver
//! names them, so that an agent's words fit every system.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;
use zbus::blocking::Connection;

use crate::apps::{Frame, Target, Window, target};
use crate::atspi::{self, Node, States, state};
use crate::turn;
use crate::wire::{Failure, Fields, Request, failure, fields};
use crate::x11;

/// The bounds of one walk.
const MOST_ELEMENTS: usize = 6_000;
const MOST_DEPTH: usize = 80;
const MOST_TIME: Duration = Duration::from_secs(12);

/// More references than any window needs. Past it the names start over, and an old one reads as gone.
const MOST_REFERENCES: usize = 50_000;

/// Roles whose elements a person presses, picks or types in.
pub const USABLE_ROLES: [&str; 17] = [
	"Button",
	"MenuItem",
	"MenuButton",
	"PopUpButton",
	"RadioButton",
	"CheckBox",
	"Link",
	"Tab",
	"TextField",
	"TextArea",
	"ComboBox",
	"Slider",
	"Incrementor",
	"Row",
	"Cell",
	"SearchField",
	"Image",
];

/// Roles a person types in.
pub const TEXT_ROLES: [&str; 5] = ["TextField", "TextArea", "ComboBox", "SearchField", "Incrementor"];

/// What an element offers, by the interfaces it has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offers {
	pub component: bool,
	pub action: bool,
	pub text: bool,
	pub editable: bool,
	pub value: bool,
	pub selection: bool,
}

impl Offers {
	fn of(interfaces: &[String]) -> Offers {
		let has = |name: &str| interfaces.iter().any(|one| one == name);
		Offers {
			component: has(atspi::COMPONENT),
			action: has(atspi::ACTION),
			text: has(atspi::TEXT),
			editable: has(atspi::EDITABLE_TEXT),
			value: has(atspi::VALUE),
			selection: has(atspi::SELECTION),
		}
	}
}

/// An element as one read found it. `frame` is in its window's points.
#[derive(Clone, Debug)]
pub struct Element {
	pub node: Node,
	pub role: &'static str,
	/// AT-SPI's own name of its role: `push button`.
	pub kind: String,
	pub label: String,
	pub value: String,
	/// How long its value is, where it is not told: a password's.
	pub value_length: Option<usize>,
	pub frame: Frame,
	pub states: Vec<&'static str>,
	pub raw: States,
	pub offers: Offers,
	/// Not shown: scrolled out, or in a closed menu.
	pub offscreen: bool,
}

impl Element {
	pub fn is(&self, state: &str) -> bool {
		self.states.contains(&state)
	}

	/// How a message names it.
	pub fn words(&self) -> String {
		format!("{} \"{}\"", self.role, self.label)
	}

	/// Whether it tells a reader anything by itself.
	pub fn says(&self) -> bool {
		!matches!(self.role, "Group" | "StaticText") || !self.label.is_empty() || !self.value.is_empty()
	}
}

/// The first `most` characters of `text`.
fn beginning(text: &str, most: usize) -> &str {
	text.char_indices().nth(most).map_or(text, |(at, _)| &text[..at])
}

/// The names given to elements, `e1`, `e2`, …: an element keeps its name while the driver runs.
#[derive(Default)]
struct References {
	names: HashMap<Node, String>,
	elements: HashMap<String, (Node, u32)>,
}

/// The last name given: none is given twice, whoever reads.
static LAST: AtomicUsize = AtomicUsize::new(0);

impl References {
	fn of(&mut self, node: &Node, pid: u32) -> String {
		if let Some(name) = self.names.get(node) {
			return name.clone();
		}
		if self.names.len() >= MOST_REFERENCES {
			self.names.clear();
			self.elements.clear();
		}
		let name = format!("e{}", LAST.fetch_add(1, Ordering::Relaxed) + 1);
		self.names.insert(node.clone(), name.clone());
		self.elements.insert(name.clone(), (node.clone(), pid));
		name
	}

	fn find(&self, name: &str, pid: u32) -> Option<Node> {
		self.elements
			.get(name)
			.filter(|(_, own)| *own == pid)
			.map(|(node, _)| node.clone())
	}
}

/// What one read of a window found.
#[derive(Default)]
pub struct Walk {
	pub found: Vec<Element>,
	/// Elements outside the window or scrolled out, left out with what is in them.
	outside: usize,
	/// Whether a bound ended it.
	cut: bool,
	seen: usize,
}

struct Walker<'a> {
	bus: &'a Connection,
	window: &'a Window,
	/// The part of the window to stay in; nothing to read what is scrolled out too.
	visible: Option<Frame>,
	deadline: Instant,
	walk: Walk,
	/// Each element once: an app may list one under two parents.
	visited: HashSet<Node>,
}

impl Walker<'_> {
	/// Visits `node` and what is in it; answers the texts directly in it, for an element without a label of its own.
	fn visit(&mut self, node: &Node, depth: usize, container: &str) -> Vec<String> {
		let visible = self.visible;
		let texts = self.visit_inside(node, depth, container);
		self.visible = visible;
		texts
	}

	fn visit_inside(&mut self, node: &Node, depth: usize, container: &str) -> Vec<String> {
		self.walk.seen += 1;
		if self.walk.seen > MOST_ELEMENTS || depth > MOST_DEPTH || Instant::now() > self.deadline || turn::is_over() {
			self.walk.cut = true;
			return Vec::new();
		}
		if !self.visited.insert(node.clone()) {
			return Vec::new();
		}
		let Some(item) = read(self.bus, node, self.window, self.visible.is_some()) else {
			return Vec::new();
		};
		if let Some(visible) = &self.visible {
			// What only holds others may say it is not shown, and far away, when it is (GTK's viewport after a scroll): what
			// is in it is looked at instead.
			let holder = item.role == "Group" && item.label.is_empty() && item.frame.x.min(item.frame.y) < -1e9;
			let away = !item.frame.is_empty() && item.frame.inside(visible).is_empty();
			if depth > 0 && !holder && (away || item.offscreen) {
				self.walk.outside += 1;
				return Vec::new();
			}
		}
		if item.kind == "separator" {
			return Vec::new();
		}
		// A button's text is its label already.
		let repeats = !container.is_empty() && item.label == container && item.value.is_empty();
		if repeats && item.role == "StaticText" {
			return Vec::new();
		}
		let (role, label, says) = (item.role, item.label.clone(), item.says());
		let place = self.walk.found.len();
		let usable = USABLE_ROLES.contains(&role);
		if says || usable {
			self.walk.found.push(item);
		}
		// What scrolls shows only what is inside it.
		if let (Some(visible), Some(own)) = (self.visible, self.walk.found.get(place))
			&& (role == "ScrollArea" || own.kind == "viewport")
			&& !own.frame.is_empty()
		{
			self.visible = Some(visible.inside(&own.frame));
		}
		let mut texts = Vec::new();
		// The arrows and the thumb of a scroll bar say nothing its value does not.
		let children = if role == "ScrollBar" {
			Vec::new()
		} else {
			atspi::children(self.bus, node).unwrap_or_default()
		};
		let first_inside = self.walk.found.len();
		for child in children {
			texts.append(&mut self.visit(&child, depth + 1, &label));
		}
		if label.is_empty() && usable && !texts.is_empty() && place < first_inside {
			self.walk.found[place].label = texts[..texts.len().min(6)].join(" ");
			// The texts are its label now: they are not listed again.
			let mut at = first_inside;
			while at < self.walk.found.len() {
				let inner = &self.walk.found[at];
				if inner.role == "StaticText" && inner.value.is_empty() && texts.contains(&inner.label) {
					self.walk.found.remove(at);
				} else {
					at += 1;
				}
			}
		}
		match role {
			"StaticText" => vec![label],
			"Image" => texts,
			_ if says => Vec::new(),
			_ => texts,
		}
	}
}

/// Reads one element; nothing where it is gone. Where only what is shown is wanted, one that is not is read no further.
fn read(bus: &Connection, node: &Node, window: &Window, shown_only: bool) -> Option<Element> {
	let raw = atspi::states(bus, node).ok()?;
	let offscreen = !raw.has(state::SHOWING) || raw.has(state::ICONIFIED);
	let kind = atspi::role_name(bus, node).ok()?;
	let offers = Offers::of(&atspi::interfaces(bus, node));
	let frame = if offers.component {
		atspi::extents(bus, node)
			.filter(|(_, _, width, height)| *width > 0 && *height > 0)
			.map(|extents| window.points(extents))
			.unwrap_or_default()
	} else {
		Frame::default()
	};
	if shown_only && offscreen {
		return Some(Element {
			node: node.clone(),
			role: "Group",
			kind,
			label: String::new(),
			value: String::new(),
			value_length: None,
			frame,
			states: Vec::new(),
			raw,
			offers,
			offscreen,
		});
	}
	let mut label = atspi::name(bus, node);
	let children = || atspi::children(bus, node).unwrap_or_default();
	let role = role(&kind, raw, &label, &children);
	let password = kind == "password text";
	let usable = USABLE_ROLES.contains(&role);
	if label.is_empty() && usable {
		label = atspi::labelled_by(bus, node)
			.iter()
			.map(|labeller| atspi::name(bus, labeller))
			.find(|name| !name.is_empty())
			.unwrap_or_default();
	}
	let (value, value_length) = value(bus, node, role, raw, offers, password);
	if label.is_empty() && role == "StaticText" {
		label = value.clone();
	}
	if label.is_empty() {
		label = atspi::description(bus, node);
	}
	let value = if role == "StaticText" && value == label {
		String::new()
	} else {
		value
	};
	let mut states = Vec::new();
	let mut add = |on: bool, name| {
		if on {
			states.push(name)
		}
	};
	add(!raw.has(state::SENSITIVE) || !raw.has(state::ENABLED), "disabled");
	add(raw.has(state::FOCUSED), "focused");
	add(raw.has(state::SELECTED) && matches!(role, "Row" | "Cell" | "Tab" | "MenuItem"), "selected");
	add(raw.has(state::EXPANDED), "expanded");
	add(raw.has(state::EXPANDABLE) && !raw.has(state::EXPANDED), "collapsed");
	add(password, "password");
	Some(Element {
		node: node.clone(),
		role,
		kind,
		label,
		value,
		value_length,
		frame,
		states,
		raw,
		offers,
		offscreen,
	})
}

/// A menu's item; nothing where `node` is none.
fn read_item(bus: &Connection, node: &Node, window: &Window) -> Option<Element> {
	read(bus, node, window, false).filter(|item| item.role == "MenuItem")
}

/// What an element holds: its text, its number, or whether it is checked; a password only by its length.
fn value(bus: &Connection, node: &Node, role: &str, raw: States, offers: Offers, password: bool) -> (String, Option<usize>) {
	if password {
		let length = atspi::text(bus, node, 0).map(|(_, length)| length);
		return (String::new(), length);
	}
	if matches!(role, "CheckBox" | "RadioButton") || raw.has(state::CHECKABLE) && role != "MenuItem" {
		let checked = if raw.has(state::INDETERMINATE) {
			"mixed"
		} else if raw.has(state::CHECKED) || raw.has(state::PRESSED) {
			"1"
		} else {
			"0"
		};
		return (checked.to_owned(), None);
	}
	if matches!(role, "PopUpButton" | "ComboBox") && offers.selection {
		let chosen: Option<(String, zbus::zvariant::OwnedObjectPath)> =
			atspi::call(bus, node, atspi::SELECTION, "GetSelectedChild", &(0i32,)).ok();
		let chosen = chosen.map(|(bus_name, path)| Node {
			bus: bus_name,
			path: path.as_str().to_owned(),
		});
		if let Some(name) = chosen.map(|chosen| atspi::name(bus, &chosen)).filter(|name| !name.is_empty()) {
			return (name, None);
		}
	}
	if offers.text && (TEXT_ROLES.contains(&role) || role == "StaticText") {
		if let Some((text, length)) = atspi::text(bus, node, 20_000) {
			return (text, (length > 20_000).then_some(length));
		}
	}
	if offers.value
		&& let Some(number) = atspi::value(bus, node)
	{
		return (number.to_string(), None);
	}
	(String::new(), None)
}

/// An element's role, named as on macOS, from AT-SPI's.
fn role(kind: &str, raw: States, label: &str, children: &dyn Fn() -> Vec<Node>) -> &'static str {
	match kind {
		"push button" | "button" if raw.has(state::HAS_POPUP) => "MenuButton",
		"push button" | "button" | "toggle button" => "Button",
		"push button menu" => "MenuButton",
		"check box" | "switch" => "CheckBox",
		"radio button" => "RadioButton",
		"menu item" | "check menu item" | "radio menu item" | "tearoff menu item" => "MenuItem",
		// GTK calls a menu's item with a menu of its own a menu, and the menu itself one without a name.
		"menu" if !label.is_empty() => "MenuItem",
		"menu" | "popup menu" => "Menu",
		"menu bar" => "MenuBar",
		"combo box" if children().is_empty() => "PopUpButton",
		"combo box" => {
			// One with a field to type in takes text; one with a list only is a pop-up button.
			if raw.has(state::EDITABLE) {
				"ComboBox"
			} else {
				"PopUpButton"
			}
		}
		"text" | "entry" | "password text" | "editbar" if raw.has(state::MULTI_LINE) => "TextArea",
		"text" | "entry" | "password text" | "editbar" => "TextField",
		"terminal" | "document text" => "TextArea",
		"spin button" => "Incrementor",
		"link" => "Link",
		"list item" | "table row" | "tree item" => "Row",
		"table cell" => "Cell",
		"label" | "static" | "caption" | "accelerator label" => "StaticText",
		"heading" => "Heading",
		"image" | "icon" | "desktop icon" => "Image",
		"slider" | "dial" => "Slider",
		"page tab" => "Tab",
		"page tab list" => "TabGroup",
		"progress bar" | "level bar" => "ProgressIndicator",
		"scroll bar" => "ScrollBar",
		"scroll pane" => "ScrollArea",
		"table" | "tree table" => "Table",
		"tree" => "Outline",
		"list" | "list box" => "List",
		"tool bar" => "Toolbar",
		"frame" | "window" | "dialog" | "alert" | "file chooser" | "color chooser" | "font chooser" => "Window",
		"document web" | "document frame" | "html container" => "WebArea",
		_ => "Group",
	}
}

/// Reads windows' elements and keeps their names.
#[derive(Default)]
pub struct Reader {
	references: References,
}

impl Reader {
	pub fn new() -> Self {
		Self::default()
	}

	/// What answers say of `item`, those that say nothing left out.
	pub fn fields(&mut self, item: &Element, pid: u32) -> Fields {
		let name = self.references.of(&item.node, pid);
		let mut fields = fields(json!({ "ref": name, "role": item.role, "at": item.frame.numbers() }));
		if !item.label.is_empty() {
			fields.insert("label".into(), json!(beginning(&item.label, 300)));
		}
		if !item.value.is_empty() && item.value != item.label {
			fields.insert("value".into(), json!(beginning(&item.value, 500)));
			let length = item.value_length.unwrap_or_else(|| item.value.chars().count());
			if length > 500 {
				fields.insert("valueLength".into(), json!(length));
			}
		} else if let Some(length) = item.value_length {
			fields.insert("valueLength".into(), json!(length));
		}
		if !item.states.is_empty() {
			fields.insert("states".into(), json!(item.states));
		}
		fields
	}

	/// The reference an answer gives `item`.
	pub fn reference(&mut self, item: &Element, pid: u32) -> String {
		self.references.of(&item.node, pid)
	}

	/// What has the keyboard's focus in a window. An app tells it only of a window that has the keyboard itself.
	pub fn focused(&mut self, target: &Target) -> Option<Element> {
		self.read(target, true)
			.ok()?
			.found
			.into_iter()
			.find(|item| item.is("focused") && item.role != "Window")
	}

	/// What `target`'s window shows now, by the names answers use.
	pub fn snapshot(&mut self, target: &Target) -> Vec<(String, Element)> {
		let found = self.read(target, false).map(|walk| walk.found).unwrap_or_default();
		found
			.into_iter()
			.filter(Element::says)
			.map(|item| (self.references.of(&item.node, target.app.pid), item))
			.collect()
	}

	/// `node` read again on its own; nothing when it is gone.
	pub fn single(&self, node: &Node, window: &Window) -> Option<Element> {
		let bus = atspi::bus().ok()?;
		let item = read(&bus, node, window, false)?;
		(!item.raw.has(6)).then_some(item)
	}

	/// The smallest element at a point of the window that `fits`.
	pub fn at(&mut self, target: &Target, point: (f64, f64), fits: impl Fn(&Element) -> bool) -> Option<Element> {
		let walk = self.read(target, false).ok()?;
		let size = |item: &Element| item.frame.width * item.frame.height;
		walk.found
			.iter()
			.filter(|item| item.frame.holds(point))
			.filter(|item| fits(item))
			.min_by(|a, b| size(a).total_cmp(&size(b)))
			.cloned()
	}

	/// What is in `item`, shown or not.
	pub fn inside(&self, item: &Element, target: &Target) -> Vec<Element> {
		let Ok(bus) = atspi::bus() else {
			return Vec::new();
		};
		let mut walker = Walker {
			bus: &bus,
			window: &target.window,
			visible: None,
			deadline: Instant::now() + MOST_TIME,
			walk: Walk::default(),
			visited: HashSet::new(),
		};
		for child in atspi::children(&bus, &item.node).unwrap_or_default() {
			walker.visit(&child, 1, &item.label);
		}
		walker.walk.found
	}

	/// The items of the menu `item` opens, or of the menu it is: its own, not those of the menus they open in turn.
	pub fn items(&self, item: &Element, target: &Target) -> Vec<Element> {
		let Ok(bus) = atspi::bus() else {
			return Vec::new();
		};
		let mut found = Vec::new();
		for child in atspi::children(&bus, &item.node).unwrap_or_default() {
			let Some(read) = read(&bus, &child, &target.window, false) else {
				continue;
			};
			if read.role == "Menu" {
				// GTK puts a pop-up button's items in a menu without a name.
				let inner = atspi::children(&bus, &child).unwrap_or_default();
				found.extend(inner.iter().filter_map(|node| read_item(&bus, node, &target.window)));
			} else if read.role == "MenuItem" {
				found.push(read);
			}
		}
		found
	}

	/// The toolkit the target's app is made with: `GTK`, `Qt`, `Gecko`; empty where it does not say.
	pub fn toolkit(&self, target: &Target) -> String {
		let (Ok(bus), Ok(window)) = (atspi::bus(), self.window_node(target)) else {
			return String::new();
		};
		let app: Option<(String, zbus::zvariant::OwnedObjectPath)> =
			atspi::call(&bus, &window, atspi::ACCESSIBLE, "GetApplication", &()).ok();
		app.map(|(bus_name, path)| Node {
			bus: bus_name,
			path: path.as_str().to_owned(),
		})
		.map(|app| atspi::text_property(&bus, &app, "org.a11y.atspi.Application", "ToolkitName"))
		.unwrap_or_default()
	}

	/// The element of the app's accessibility that is the target's window.
	pub fn window_node(&self, target: &Target) -> Result<Node, Failure> {
		let bus = atspi::bus()?;
		let name = &target.app.name;
		let apps = atspi::apps(&bus)?;
		let own: Vec<Node> = apps
			.into_iter()
			.filter(|(_, pid)| *pid == target.app.pid)
			.map(|(app, _)| app)
			.collect();
		if own.is_empty() {
			let message = format!(
				"{name} shows no accessibility: it may need it turned on first (the permissions request), and to be started \
				 again."
			);
			return Err(failure("unsupported", message));
		}
		let window = &target.window;
		let mut best: Option<(i64, Node)> = None;
		for top in own.iter().flat_map(|app| atspi::children(&bus, app).unwrap_or_default()) {
			let kind = atspi::role_name(&bus, &top).unwrap_or_default();
			if !matches!(role(&kind, States::default(), "", &Vec::new), "Window") {
				continue;
			}
			let states = atspi::states(&bus, &top).unwrap_or_default();
			let title = atspi::name(&bus, &top);
			let place = atspi::extents(&bus, &top);
			let distance = place.map_or(10_000, |(x, y, width, height)| {
				let place = window.place;
				let apart = |a: i32, b: i32| (i64::from(a) - i64::from(b)).abs();
				(apart(x, place.x) + apart(y, place.y) + (apart(width, place.width) + apart(height, place.height)) / 2)
					.min(10_000)
			});
			let score = distance
				+ if title == window.title { 0 } else { 5_000 }
				+ if states.has(state::SHOWING) { 0 } else { 20_000 };
			if best.as_ref().is_none_or(|(least, _)| score < *least) {
				best = Some((score, top));
			}
		}
		best.filter(|(score, _)| *score < 20_000).map(|(_, node)| node).ok_or_else(|| {
			failure(
				"no_window",
				format!("{name} shows no accessibility for its window \"{}\"", window.title),
			)
		})
	}

	/// The open menus of the target's app that are windows of their own: a context menu, a pop-up's list.
	fn menus(&self, bus: &Connection, target: &Target, window: &Node) -> Vec<Node> {
		let open = x11::x()
			.map(|x| x.menus())
			.unwrap_or_default()
			.into_iter()
			.any(|(_, pid)| pid.is_none_or(|pid| pid == target.app.pid));
		if !open {
			return Vec::new();
		}
		let Some(app) = atspi::parent(bus, window) else {
			return Vec::new();
		};
		atspi::children(bus, &app)
			.unwrap_or_default()
			.into_iter()
			.filter(|top| top != window)
			.filter(|top| atspi::states(bus, top).is_ok_and(|states| states.has(state::SHOWING)))
			.filter(|top| {
				let kind = atspi::role_name(bus, top).unwrap_or_default();
				matches!(kind.as_str(), "window" | "menu" | "popup menu")
			})
			.collect()
	}

	/// What a request's window shows now: its open menus first, then its elements.
	pub fn read(&mut self, target: &Target, offscreen: bool) -> Result<Walk, Failure> {
		let bus = atspi::bus()?;
		let window = self.window_node(target)?;
		let visible = (!offscreen && target.window.on_screen).then(|| target.window.whole());
		let mut walker = Walker {
			bus: &bus,
			window: &target.window,
			visible: None,
			deadline: Instant::now() + MOST_TIME,
			walk: Walk::default(),
			visited: HashSet::new(),
		};
		// A menu may reach out of the window it belongs to.
		for menu in self.menus(&bus, target, &window) {
			walker.visit(&menu, 1, "");
		}
		walker.visible = visible;
		walker.visit(&window, 0, "");
		Ok(walker.walk)
	}

	/// The `tree` request: the elements of a window, those whose label or value holds `label` and whose role is `role`.
	pub fn tree(&mut self, request: &Request) -> Result<Fields, Failure> {
		let target = target(request)?;
		let walk = self.read(&target, request.offscreen)?;
		let wanted = request.label.as_deref().map(str::to_lowercase);
		let holds = |text: &str| {
			wanted
				.as_ref()
				.is_none_or(|wanted| text.to_lowercase().contains(wanted))
		};
		let found: Vec<_> = walk
			.found
			.iter()
			.filter(|item| {
				request
					.role
					.as_deref()
					.is_none_or(|role| item.role.eq_ignore_ascii_case(role))
			})
			.filter(|item| holds(&item.label) || holds(&item.value))
			.collect();
		let limit = request.limit.unwrap_or(300);
		let pid = target.app.pid;
		let rows: Vec<_> = found.iter().take(limit).map(|item| self.fields(item, pid)).collect();
		let mut answer = fields(json!({ "app": target.app.name, "window": target.window.fields(), "elements": rows }));
		if found.len() > limit {
			answer.insert("more".into(), json!(found.len() - limit));
		}
		if walk.outside > 0 {
			answer.insert("scrolledOut".into(), json!(walk.outside));
		}
		if walk.cut {
			answer.insert("cut".into(), json!(true));
		}
		Ok(answer)
	}

	/// Whether `node` is in the target's window, or in a menu of its app.
	fn is_in(&self, node: &Node, target: &Target) -> bool {
		let (Ok(bus), Ok(window)) = (atspi::bus(), self.window_node(target)) else {
			return false;
		};
		if node.bus != window.bus {
			return false;
		}
		let mut at = node.clone();
		for _ in 0..MOST_DEPTH {
			if at == window {
				return true;
			}
			let Some(parent) = atspi::parent(&bus, &at) else {
				return false;
			};
			if parent.path == "/org/a11y/atspi/accessible/root" {
				// A window of its own of the same app: one of its menus, not another of its windows.
				let kind = atspi::role_name(&bus, &at).unwrap_or_default();
				return matches!(kind.as_str(), "window" | "menu" | "popup menu");
			}
			at = parent;
		}
		false
	}

	/// The one element a request names, by reference or by label and role: what is shown first, then what is scrolled out.
	pub fn find(&mut self, request: &Request, target: &Target, roles: &[&str]) -> Result<Element, Failure> {
		let name = &target.app.name;
		if let Some(reference) = &request.r#ref {
			let found = self.references.find(reference, target.app.pid);
			let item = found.and_then(|node| self.single(&node, &target.window));
			let Some(item) = item else {
				let message = format!("{reference} is no longer in {name}. Read the window again.");
				return Err(failure("gone", message));
			};
			if !self.is_in(&item.node, target) {
				let message =
					format!("{reference} is not in this window of {name}. Name its window, or read this one again.");
				return Err(failure("no_match", message));
			}
			return Ok(item);
		}
		let wanted = words(request);
		for offscreen in [false, true] {
			let walk = self.read(target, offscreen)?;
			let matches = best(&walk.found, request, roles);
			if let [only] = matches[..] {
				return Ok(only.clone());
			}
			if !matches.is_empty() {
				let candidates: Vec<_> = matches
					.iter()
					.take(12)
					.map(|item| self.fields(item, target.app.pid))
					.collect();
				let message = format!(
					"{} elements match {wanted}. Give the ref of the one you mean.",
					matches.len()
				);
				return Err(failure("ambiguous", message).with(fields(json!({ "candidates": candidates }))));
			}
		}
		Err(failure(
			"no_match",
			format!("nothing in this window of {name} matches {wanted}"),
		))
	}
}

/// How a message names what a request looks for.
fn words(request: &Request) -> String {
	let label = request.label.as_ref().map(|label| format!("\"{label}\""));
	[request.role.clone(), label]
		.into_iter()
		.flatten()
		.collect::<Vec<_>>()
		.join(" ")
}

/// The elements that fit a request best: the same label before one that starts with it, before one that holds it.
fn best<'a>(items: &'a [Element], request: &Request, roles: &[&str]) -> Vec<&'a Element> {
	let fitting: Vec<&Element> = items
		.iter()
		.filter(|item| match &request.role {
			Some(role) => item.role.eq_ignore_ascii_case(role),
			None => roles.contains(&item.role),
		})
		.collect();
	let Some(wanted) = request.label.as_deref().map(str::to_lowercase) else {
		return fitting;
	};
	let fits: [fn(&str, &str) -> bool; 3] = [|a, b| a == b, |a, b| a.starts_with(b), |a, b| a.contains(b)];
	for fit in fits {
		let matches: Vec<_> = fitting
			.iter()
			.copied()
			.filter(|item| fit(&item.label.to_lowercase(), &wanted))
			.collect();
		// A button and the picture in it are one thing to a person.
		let pressed: Vec<_> = matches
			.iter()
			.copied()
			.filter(|item| item.role != "Image" && item.role != "Cell")
			.collect();
		if !matches.is_empty() {
			return if pressed.is_empty() { matches } else { pressed };
		}
	}
	Vec::new()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn element(role: &'static str, label: &str) -> Element {
		Element {
			node: Node {
				bus: ":1.1".into(),
				path: format!("/{label}"),
			},
			role,
			kind: String::new(),
			label: label.to_owned(),
			value: String::new(),
			value_length: None,
			frame: Frame::default(),
			states: Vec::new(),
			raw: States::default(),
			offers: Offers::default(),
			offscreen: false,
		}
	}

	#[test]
	fn the_same_label_wins_over_one_that_starts_with_it_over_one_that_holds_it() {
		let items = [
			element("Button", "Save as"),
			element("Button", "Save"),
			element("Button", "Autosave"),
			element("StaticText", "Save"),
		];
		let asked = |label: &str| Request {
			label: Some(label.to_owned()),
			..Default::default()
		};
		let labels = |found: Vec<&Element>| found.iter().map(|item| item.label.clone()).collect::<Vec<_>>();
		assert_eq!(labels(best(&items, &asked("save"), &USABLE_ROLES)), ["Save"]);
		assert_eq!(labels(best(&items, &asked("sa"), &USABLE_ROLES)), ["Save as", "Save"]);
		assert_eq!(labels(best(&items, &asked("auto"), &USABLE_ROLES)), ["Autosave"]);
		let text = Request {
			role: Some("statictext".into()),
			..asked("save")
		};
		assert_eq!(labels(best(&items, &text, &USABLE_ROLES)), ["Save"]);
		assert!(best(&items, &asked("open"), &USABLE_ROLES).is_empty());
	}

	#[test]
	fn roles_are_named_as_on_macos() {
		let none = States::default();
		let no_children = Vec::new;
		assert_eq!(role("push button", none, "Greet", &no_children), "Button");
		assert_eq!(role("menu", none, "File", &no_children), "MenuItem");
		assert_eq!(role("menu", none, "", &no_children), "Menu");
		assert_eq!(role("combo box", none, "Colour", &no_children), "PopUpButton");
		let multi = States(1 << state::MULTI_LINE);
		assert_eq!(role("text", multi, "", &no_children), "TextArea");
		assert_eq!(role("password text", none, "", &no_children), "TextField");
		assert_eq!(role("frame", none, "", &no_children), "Window");
		assert_eq!(role("filler", none, "", &no_children), "Group");
	}

	#[test]
	fn a_reference_names_one_element_of_one_app() {
		let mut references = References::default();
		let one = element("Button", "one");
		let name = references.of(&one.node, 7);
		assert_eq!(references.of(&one.node, 7), name);
		assert_eq!(references.find(&name, 7), Some(one.node.clone()));
		assert_eq!(references.find(&name, 8), None);
		assert_ne!(references.of(&element("Button", "two").node, 7), name);
	}
}

//! The actions: each on one app and window, by element where it names one, and guarded (`guard.rs`). An element's own
//! accessibility comes first (AT-SPI actions, its editable text, its value, its selection): it needs neither the keyboard
//! nor the window in front. Keys go to the window alone. The driver's own mouse and keyboard (XTest) are used only where
//! the caller says `mayDisturb`, as a person at the computer notices them.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::apps::{Target, target};
use crate::atspi::{self, state};
use crate::elements::{Element, Reader, TEXT_ROLES, USABLE_ROLES};
use crate::guard::{Surroundings, give_back, go_on, guarded, need_pause};
use crate::keys::{self, Chord};
use crate::wire::{Answer, Failure, Fields, Request, failure, fields};
use crate::x11::{X, x};
use crate::{person, system, turn};

/// The names apps give the action that presses, in the order they are tried.
const PRESSES: [&str; 8] = ["click", "press", "activate", "toggle", "jump", "open", "select", "expand or contract"];

/// Refuses what a person at the computer would notice, unless the caller accepts it.
fn need_may_disturb(request: &Request, what: &str) -> Result<(), Failure> {
	if request.may_disturb {
		return Ok(());
	}
	let message = format!("{what} needs the computer's own mouse or keyboard, which the person there notices. Say mayDisturb: true if that is all right.");
	Err(failure("may_disturb", message))
}

/// The `press` request: an element's own press; with `menu`, an item of the menu bar; with `choose`, an item of what it
/// opens.
pub fn press(reader: &mut Reader, request: &Request) -> Result<Answer, Failure> {
	let target = target(request)?;
	if let Some(menu) = &request.menu {
		return press_menu(reader, request, &target, menu);
	}
	if !request.names_element() {
		return Err(failure("bad_request", "name what to press: a label, a role or a ref"));
	}
	let item = reader.find(request, &target, &USABLE_ROLES)?;
	if item.is("disabled") {
		let element = json!({ "element": reader.fields(&item, target.app.pid) });
		return Err(failure("disabled", format!("{} is disabled", item.words())).with(fields(element)));
	}
	if request.context_menu {
		need_may_disturb(request, &format!("The context menu of {}", item.words()))?;
		return guarded(reader, &target, request, |reader| context_menu(reader, &target, request, &item));
	}
	press_item(reader, request, &target, item)
}

fn press_item(reader: &mut Reader, request: &Request, target: &Target, item: Element) -> Result<Answer, Failure> {
	guarded(reader, target, request, |reader| {
		let described = json!(reader.fields(&item, target.app.pid));
		let opens = matches!(item.role, "PopUpButton" | "ComboBox" | "MenuButton")
			|| item.role == "MenuItem" && item.raw.has(state::EXPANDABLE)
			|| item.role == "MenuItem" && item.kind == "menu";
		if opens {
			// What it would open is read without opening it: nothing shows, nothing takes the keyboard.
			let items = reader.items(&item, target);
			if !items.is_empty() || request.choose.is_some() {
				let mut did = fields(json!({ "element": described }));
				match &request.choose {
					Some(choice) => {
						let chose = choose(reader, target, &item, &items, choice)?;
						did.insert("did".into(), json!("chose"));
						did.insert("chose".into(), json!(chose));
					}
					None => {
						did.insert("did".into(), json!("listed"));
						did.insert("menu".into(), menu_rows(&items));
					}
				}
				return Ok(did);
			}
		}
		let did = perform(&item, target)?;
		Ok(fields(json!({ "did": did, "element": described })))
	})
}

/// The items of a menu as an answer lists them.
fn menu_rows(items: &[Element]) -> Value {
	json!(items
		.iter()
		.map(|item| json!({ "item": item.label, "disabled": item.is("disabled") }))
		.collect::<Vec<_>>())
}

/// Takes the item `choice` names of what `opener` opens (`Font > Bold` goes deeper); answers its label, as deep as it went.
fn choose(reader: &mut Reader, target: &Target, opener: &Element, items: &[Element], choice: &str) -> Result<String, Failure> {
	let (first, rest) = choice
		.split_once('>')
		.map_or((choice.trim(), None), |(first, rest)| (first.trim(), Some(rest.trim())));
	let wanted = first.to_lowercase();
	let fits: [fn(&str, &str) -> bool; 3] = [|a, b| a == b, |a, b| a.starts_with(b), |a, b| a.contains(b)];
	let found = fits.iter().find_map(|fit| {
		let matches: Vec<&Element> = items
			.iter()
			.filter(|item| fit(&item.label.to_lowercase(), &wanted))
			.collect();
		(!matches.is_empty()).then_some(matches)
	});
	let names: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
	let item = match found.as_deref() {
		Some([only]) => (*only).clone(),
		Some(several) => {
			let labels: Vec<&str> = several.iter().map(|item| item.label.as_str()).collect();
			let message = format!("{} items match {first}: {}", several.len(), labels.join(", "));
			return Err(failure("ambiguous", message));
		}
		None => {
			let message = format!("{} has no item {first}. It has: {}", opener.words(), names.join(", "));
			return Err(failure("no_match", message));
		}
	};
	if item.is("disabled") {
		return Err(failure("disabled", format!("{} is disabled", item.words())));
	}
	if let Some(rest) = rest {
		let deeper = reader.items(&item, target);
		return Ok(format!("{} > {}", item.label, choose(reader, target, &item, &deeper, rest)?));
	}
	go_on(target)?;
	// A pop-up button takes its choice as a selection: its list never opens.
	if matches!(opener.role, "PopUpButton" | "ComboBox") && opener.offers.selection {
		let bus = atspi::bus()?;
		let index = atspi::index_in_parent(&bus, &item.node)
			.ok_or_else(|| failure("gone", format!("{} is gone", item.words())))?;
		if atspi::select_child(&bus, &opener.node, index).map_err(atspi::broke)? {
			return Ok(item.label);
		}
	}
	perform(&item, target)?;
	Ok(item.label)
}

/// An item of the menu bar, by the labels on the way to it: `File > Save`. Its menus are not opened.
fn press_menu(reader: &mut Reader, request: &Request, target: &Target, menu: &str) -> Result<Answer, Failure> {
	let (first, rest) = menu
		.split_once('>')
		.map_or((menu.trim(), None), |(first, rest)| (first.trim(), Some(rest.trim())));
	let named = Request {
		label: Some(first.to_owned()),
		role: Some("MenuItem".to_owned()),
		..Default::default()
	};
	let item = reader.find(&named, target, &["MenuItem"]).map_err(|_| {
		failure(
			"no_match",
			format!("{} has no menu {first} in a menu bar", target.app.name),
		)
	})?;
	let chosen = Request {
		choose: rest.map(str::to_owned).or(request.choose.clone()),
		..request.clone()
	};
	press_item(reader, &chosen, target, item)
}

/// Presses `item` through its own action; answers what it did.
fn perform(item: &Element, target: &Target) -> Result<&'static str, Failure> {
	go_on(target)?;
	let bus = atspi::bus()?;
	if TEXT_ROLES.contains(&item.role) {
		let message = format!("{} is a field: type in it, or send keys", item.words());
		return Err(failure("no_action", message));
	}
	if item.offers.action {
		let actions = atspi::actions(&bus, &item.node);
		let index = PRESSES
			.iter()
			.find_map(|wanted| actions.iter().position(|name| name.eq_ignore_ascii_case(wanted)))
			.or((!actions.is_empty()).then_some(0));
		if let Some(index) = index {
			if atspi::do_action(&bus, &item.node, index as i32).map_err(atspi::broke)? {
				return Ok("pressed");
			}
			return Err(failure("failed", format!("{} took no press", item.words())));
		}
	}
	// A row of a list is chosen by its list.
	if matches!(item.role, "Row" | "Cell")
		&& let Some(list) = atspi::parent(&bus, &item.node)
		&& let Some(index) = atspi::index_in_parent(&bus, &item.node)
		&& atspi::interfaces(&bus, &list).iter().any(|name| name == atspi::SELECTION)
		&& atspi::select_child(&bus, &list, index).map_err(atspi::broke)?
	{
		return Ok("selected");
	}
	let message = format!("{} can't be pressed here: it offers no action", item.words());
	Err(failure("no_action", message))
}

/// Opens an element's context menu with the computer's own mouse, takes `choose` of it or lists it, and closes it.
fn context_menu(reader: &mut Reader, target: &Target, request: &Request, item: &Element) -> Result<Fields, Failure> {
	let x = x()?;
	let opened = with_own_input(&x, target, |x| {
		click_at(x, target.window.screen(item.frame.middle()), 3, 1)?;
		Ok(wait_for_menu(x, target, Duration::from_secs(2)))
	})?;
	if !opened {
		return Err(failure("no_action", "no context menu opened"));
	}
	let described = json!(reader.fields(item, target.app.pid));
	let items: Vec<Element> = reader
		.read(target, true)?
		.found
		.into_iter()
		.filter(|found| found.role == "MenuItem" && !found.offscreen)
		.collect();
	let mut did = fields(json!({ "did": "opened its context menu", "element": described }));
	match &request.choose {
		Some(choice) => {
			let menu = Element {
				label: "its context menu".to_owned(),
				..item.clone()
			};
			let chose = choose(reader, target, &menu, &items, choice);
			close_menus(&x, target)?;
			did.insert("chose".into(), json!(chose?));
		}
		None => {
			did.insert("menu".into(), menu_rows(&items));
			close_menus(&x, target)?;
		}
	}
	Ok(did)
}

/// Whether a menu of the target's app is open in a window of its own.
fn menu_open(x: &X, target: &Target) -> bool {
	x.menus()
		.iter()
		.any(|(_, pid)| pid.is_none_or(|pid| pid == target.app.pid))
}

fn wait_for_menu(x: &X, target: &Target, most: Duration) -> bool {
	let deadline = Instant::now() + most;
	while !menu_open(x, target) {
		if Instant::now() > deadline {
			return false;
		}
		std::thread::sleep(Duration::from_millis(30));
	}
	true
}

/// Closes the target app's open menus as a person does: Escape, which the menu that holds the keyboard takes.
fn close_menus(x: &X, target: &Target) -> Result<(), Failure> {
	for _ in 0..4 {
		if !menu_open(x, target) {
			return Ok(());
		}
		let escape = x
			.key_for(0xff1b)
			.ok_or_else(|| failure("unsupported", "this keyboard has no Escape key"))?;
		x.press_key(escape.0, true)?;
		x.press_key(escape.0, false)?;
		person::sent();
		x.sync();
		std::thread::sleep(Duration::from_millis(120));
	}
	if menu_open(x, target) {
		return Err(failure("menu_open", "a menu stayed open: Escape did not close it"));
	}
	Ok(())
}

/// Runs `act` with the computer's own mouse and keyboard on the target's window: in a pause of the person's input, with
/// the window brought to the front for it where it is not, and the pointer and the window in front put back after.
fn with_own_input<T>(x: &X, target: &Target, act: impl FnOnce(&X) -> Result<T, Failure>) -> Result<T, Failure> {
	turn::go_on()?;
	system::need_desktop()?;
	need_pause()?;
	let before = Surroundings::now()?;
	let pointer = x.pointer().map(|(at, _, _)| at);
	let result = act(x);
	if let Some(pointer) = pointer {
		let _ = x.move_pointer(pointer);
		person::sent();
	}
	x.sync();
	if x.active() != before.front_window() {
		give_back(&before);
	}
	result
}

/// Clicks `count` times with `button` at a place on the screen.
fn click_at(x: &X, at: (i32, i32), button: u8, count: u32) -> Result<(), Failure> {
	x.move_pointer(at)?;
	person::sent();
	for _ in 0..count {
		turn::go_on()?;
		x.press_button(button, true)?;
		x.press_button(button, false)?;
		person::sent();
		std::thread::sleep(Duration::from_millis(40));
	}
	x.sync();
	Ok(())
}

/// The field a request types into: the one it names, else the one with the focus.
fn field(reader: &mut Reader, request: &Request, target: &Target) -> Result<Element, Failure> {
	if request.names_element() {
		return reader.find(request, target, &TEXT_ROLES);
	}
	reader.focused(target).ok_or_else(|| {
		let message = format!(
			"Nothing in {} has the keyboard's focus that a request can see: an app tells it only of a window in front. Name \
			 the field to type in.",
			target.app.name
		);
		failure("no_focus", message)
	})
}

/// The `type` request: text into a field, through its editable text; with `replace`, instead of what it holds.
pub fn type_text(reader: &mut Reader, request: &Request) -> Result<Answer, Failure> {
	let text = request
		.text
		.clone()
		.ok_or_else(|| failure("bad_request", "say what to type: text"))?;
	let target = target(request)?;
	let item = field(reader, request, &target)?;
	if item.is("disabled") {
		return Err(failure("disabled", format!("{} is disabled", item.words())));
	}
	if !item.offers.editable {
		let message = format!("{} takes no text in the background: it offers no editable text", item.words());
		return Err(failure("not_typed", message).with(fields(json!({ "typed": 0 }))));
	}
	guarded(reader, &target, request, |reader| {
		go_on(&target)?;
		let bus = atspi::bus()?;
		let before = reader.single(&item.node, &target.window);
		let done = if request.replace {
			atspi::set_text(&bus, &item.node, &text)
		} else {
			let length = before.as_ref().map_or(0, |item| item.value.chars().count());
			let caret = atspi::caret(&bus, &item.node).filter(|at| *at >= 0 && *at as usize <= length);
			atspi::insert_text(&bus, &item.node, caret.unwrap_or(length as i32), &text)
		};
		if !done.map_err(atspi::broke)? {
			let message = format!("{} did not take the text", item.words());
			return Err(failure("not_typed", message).with(fields(json!({ "typed": 0 }))));
		}
		std::thread::sleep(Duration::from_millis(60));
		let after = reader.single(&item.node, &target.window);
		let arrived = arrived(before.as_ref(), after.as_ref(), &text, request.replace);
		let described = after.as_ref().map(|after| reader.fields(after, target.app.pid));
		Ok(fields(json!({ "did": "typed", "element": described, "arrived": arrived, "typed": text.chars().count() })))
	})
}

/// Whether text arrived as it was typed: `yes`, `changed` where the field holds something else, `unknown` where it does not
/// say (a password says only its length).
fn arrived(before: Option<&Element>, after: Option<&Element>, text: &str, replace: bool) -> &'static str {
	let Some(after) = after else { return "unknown" };
	let typed = text.chars().count();
	if after.is("password") {
		let was = before.and_then(|before| before.value_length).unwrap_or(0);
		let wanted = if replace { typed } else { was + typed };
		return match after.value_length {
			Some(length) if length == wanted => "yes",
			Some(_) => "changed",
			None => "unknown",
		};
	}
	let fits = if replace { after.value == text } else { after.value.contains(text) };
	if fits {
		"yes"
	} else if before.is_none_or(|before| before.value != after.value) {
		"changed"
	} else {
		"unknown"
	}
}

/// The `key` request: a key with its modifiers, `count` times. In the background it is done through what has the focus
/// in the window (`background_key`): the keys of editing in a field, Return and Space on what can be pressed; X gives keys
/// only to the window in front, and GTK and Qt take none sent to a window alone. With `mayDisturb` it is typed with the
/// computer's own keyboard into the window brought to the front for it.
pub fn key(reader: &mut Reader, request: &Request) -> Result<Answer, Failure> {
	let name = request
		.key
		.as_deref()
		.ok_or_else(|| failure("bad_request", "name a key"))?;
	let chord = keys::chord(name)?;
	if chord.with.super_key {
		let message = "a shortcut with the Super key acts on the whole desktop, not on one app";
		return Err(failure("unsupported", message));
	}
	let target = target(request)?;
	let count = request.count.unwrap_or(1).clamp(1, 100);
	let named = request
		.names_element()
		.then(|| reader.find(request, &target, &USABLE_ROLES))
		.transpose()?;
	if request.may_disturb {
		let x = x()?;
		let (code, shift) = x
			.key_for(chord.symbol)
			.ok_or_else(|| failure("unsupported", format!("no key of this keyboard types {name}")))?;
		return guarded(reader, &target, request, |reader| {
			own_keys(reader, &x, &target, named.as_ref(), chord, code, shift, count)?;
			Ok(after_keys(reader, &target, named.as_ref(), name))
		});
	}
	let item = match named {
		Some(item) if item.is("focused") => item,
		Some(item) => {
			let message = format!(
				"{} does not have the keyboard's focus in its window: a key would act on something else. Press it, type \
				 into it, or say mayDisturb: true to bring the window to the front and give it the focus for the key.",
				item.words()
			);
			return Err(failure("no_focus", message));
		}
		None => reader.focused(&target).ok_or_else(|| {
			let message = format!(
				"Nothing in this window of {} has the keyboard's focus: name what the key is for, or say mayDisturb: true.",
				target.app.name
			);
			failure("no_focus", message)
		})?,
	};
	guarded(reader, &target, request, |reader| {
		for _ in 0..count {
			go_on(&target)?;
			background_key(&target, chord, name, &item)?;
		}
		std::thread::sleep(Duration::from_millis(60));
		Ok(after_keys(reader, &target, Some(&item), name))
	})
}

/// Does what key `chord` does to `item`, which has the focus in its window, through its own accessibility: the keys of
/// editing in a field (characters, Backspace, Delete, the arrows left and right, Home, End, Ctrl+A), Return and Space on
/// what can be pressed, Return in a field that takes it. Refused with `may_disturb` for any other: it needs the keyboard.
fn background_key(target: &Target, chord: Chord, name: &str, item: &Element) -> Result<(), Failure> {
	let bus = atspi::bus()?;
	let with = chord.with;
	let plain = !with.ctrl && !with.alt;
	let field = item.offers.text && TEXT_ROLES.contains(&item.role);
	let needs_keyboard = || {
		let message = format!(
			"{name} needs the keyboard: on Linux an app takes keys only in the window in front. Say mayDisturb: true to bring \
			 the window to the front for it, or press or type instead."
		);
		failure("may_disturb", message)
	};
	let character = char::from_u32(chord.symbol).filter(|_| chord.symbol < 0xff00 && plain);
	if !field {
		return match chord.symbol {
			0xff0d | 0x20 if plain && !TEXT_ROLES.contains(&item.role) => perform(item, target).map(|_| ()),
			_ => Err(needs_keyboard()),
		};
	}
	let length = atspi::text(&bus, &item.node, 0).map_or(0, |(_, length)| length as i32);
	let caret = atspi::caret(&bus, &item.node).unwrap_or(length).clamp(0, length);
	let selected = atspi::selection(&bus, &item.node);
	let edit = |done: zbus::Result<bool>| -> Result<(), Failure> {
		if done.map_err(atspi::broke)? {
			Ok(())
		} else {
			Err(failure("not_typed", format!("{} did not take {name}", item.words())))
		}
	};
	let editable = || {
		if item.offers.editable {
			Ok(())
		} else {
			Err(failure("not_typed", format!("{} can't be changed", item.words())))
		}
	};
	let multi_line = item.role == "TextArea";
	match (chord.symbol, character) {
		// Return in a field of one line is what it does with it: GTK and Qt call that its action.
		(0xff0d, _) if plain && !multi_line => {
			let actions = atspi::actions(&bus, &item.node);
			let index = actions.iter().position(|action| action == "activate").ok_or_else(needs_keyboard)?;
			edit(atspi::do_action(&bus, &item.node, index as i32))
		}
		(0xff0d, _) if plain => {
			editable()?;
			replace_selection(&bus, item, selected, caret, "\n", &edit)
		}
		(0xff08, _) if plain => {
			editable()?;
			match selected {
				Some((start, end)) => edit(atspi::delete_text(&bus, &item.node, start, end)),
				None if caret > 0 => edit(atspi::delete_text(&bus, &item.node, caret - 1, caret)),
				None => Ok(()),
			}
		}
		(0xffff, _) if plain => {
			editable()?;
			match selected {
				Some((start, end)) => edit(atspi::delete_text(&bus, &item.node, start, end)),
				None if caret < length => edit(atspi::delete_text(&bus, &item.node, caret, caret + 1)),
				None => Ok(()),
			}
		}
		(0xff51, _) if plain && !with.shift => edit(atspi::set_caret(&bus, &item.node, (caret - 1).max(0))),
		(0xff53, _) if plain && !with.shift => edit(atspi::set_caret(&bus, &item.node, (caret + 1).min(length))),
		(0xff50, _) if plain && !with.shift && !multi_line => edit(atspi::set_caret(&bus, &item.node, 0)),
		(0xff57, _) if plain && !with.shift && !multi_line => edit(atspi::set_caret(&bus, &item.node, length)),
		(symbol, _) if with.ctrl && !with.alt && !with.shift && symbol == u32::from('a') => {
			edit(atspi::select_text(&bus, &item.node, 0, length))
		}
		(_, Some(character)) if !character.is_control() => {
			editable()?;
			replace_selection(&bus, item, selected, caret, &character.to_string(), &edit)
		}
		_ => Err(needs_keyboard()),
	}
}

/// Puts `text` where the selection is, or at the caret.
fn replace_selection(
	bus: &zbus::blocking::Connection,
	item: &Element,
	selected: Option<(i32, i32)>,
	caret: i32,
	text: &str,
	edit: &dyn Fn(zbus::Result<bool>) -> Result<(), Failure>,
) -> Result<(), Failure> {
	let at = match selected {
		Some((start, end)) => {
			edit(atspi::delete_text(bus, &item.node, start, end))?;
			start
		}
		None => caret,
	};
	edit(atspi::insert_text(bus, &item.node, at, text))
}

/// What a key request answers: what it sent, and what has the focus now.
fn after_keys(reader: &mut Reader, target: &Target, named: Option<&Element>, name: &str) -> Fields {
	let mut did = fields(json!({ "did": format!("sent {name}") }));
	let now = match named {
		Some(item) => reader.single(&item.node, &target.window),
		None => reader.focused(target),
	};
	if let Some(now) = now {
		did.insert("focus".into(), json!(reader.fields(&now, target.app.pid)));
		if let Ok(bus) = atspi::bus()
			&& now.offers.text
		{
			let caret = atspi::caret(&bus, &now.node).unwrap_or(0).max(0);
			let selection = atspi::selection(&bus, &now.node).map_or([caret, 0], |(start, end)| [start, end - start]);
			did.insert("selection".into(), json!(selection));
		}
	}
	did
}

/// Types a key with the computer's own keyboard into the target's window, which comes to the front for it.
#[allow(clippy::too_many_arguments)]
fn own_keys(
	reader: &Reader,
	x: &X,
	target: &Target,
	named: Option<&Element>,
	chord: Chord,
	code: u8,
	shift: u16,
	count: u32,
) -> Result<(), Failure> {
	let mut held: Vec<u8> = chord
		.with
		.symbols()
		.into_iter()
		.filter_map(|symbol| x.key_for(symbol).map(|(code, _)| code))
		.collect();
	if shift != 0 && !chord.with.shift {
		held.extend(x.key_for(0xffe1).map(|(code, _)| code));
	}
	with_own_input(x, target, |x| {
		bring_to_front(x, target)?;
		if let Some(item) = named {
			let bus = atspi::bus()?;
			atspi::grab_focus(&bus, &item.node).map_err(atspi::broke)?;
			std::thread::sleep(Duration::from_millis(60));
			let now = reader.single(&item.node, &target.window);
			if !now.is_some_and(|now| now.is("focused")) {
				return Err(failure("no_focus", format!("{} took no focus", item.words())));
			}
		}
		let result = (|| {
			for code in &held {
				x.press_key(*code, true)?;
			}
			for _ in 0..count {
				turn::go_on()?;
				need_pause()?;
				x.press_key(code, true)?;
				x.press_key(code, false)?;
				person::sent();
				std::thread::sleep(Duration::from_millis(12));
			}
			Ok(())
		})();
		for code in held.iter().rev() {
			let _ = x.press_key(*code, false);
		}
		person::sent();
		x.sync();
		std::thread::sleep(Duration::from_millis(60));
		result
	})
}

/// Brings the target's window to the front with the keyboard, and waits until it is.
fn bring_to_front(x: &X, target: &Target) -> Result<(), Failure> {
	x.activate(target.window.xid)?;
	let deadline = Instant::now() + Duration::from_millis(800);
	while x.focused() != Some(target.window.xid) && x.active() != Some(target.window.xid) {
		if Instant::now() > deadline {
			return Err(failure("failed", "the window did not come to the front"));
		}
		std::thread::sleep(Duration::from_millis(20));
	}
	Ok(())
}

/// Where a request points: the middle of the element it names, or its `x` and `y`.
fn place(reader: &mut Reader, request: &Request, target: &Target) -> Result<((f64, f64), Option<Element>), Failure> {
	if request.names_element() {
		let item = reader.find(request, target, &USABLE_ROLES)?;
		if item.offscreen || item.frame.is_empty() {
			return Err(failure("not_on_screen", format!("{} is not on the screen", item.words())));
		}
		return Ok((item.frame.middle(), Some(item)));
	}
	match (request.x, request.y) {
		(Some(x), Some(y)) => {
			if !target.window.whole().holds((x, y)) {
				return Err(failure("bad_request", "the place is outside the window"));
			}
			Ok(((x, y), None))
		}
		_ => Err(failure("bad_request", "name an element, or a place: x and y")),
	}
}

/// The `click` request: the computer's own mouse at an element or a place of the window. It needs `mayDisturb`.
pub fn click(reader: &mut Reader, request: &Request) -> Result<Answer, Failure> {
	let target = target(request)?;
	let (point, item) = place(reader, request, &target)?;
	need_may_disturb(request, "A click")?;
	let button = match request.button.as_deref() {
		None | Some("left") => 1,
		Some("middle") => 2,
		Some("right") => 3,
		Some(other) => return Err(failure("bad_request", format!("{other} is no button: left, right, middle"))),
	};
	let count = request.count.unwrap_or(1).clamp(1, 3);
	let x = x()?;
	guarded(reader, &target, request, |reader| {
		with_own_input(&x, &target, |x| click_at(x, target.window.screen(point), button, count))?;
		let mut did = fields(json!({ "did": "clicked" }));
		if let Some(item) = item {
			did.insert("element".into(), json!(reader.fields(&item, target.app.pid)));
		}
		Ok(did)
	})
}

/// The `scroll` request: by the scroll bars of what scrolls there; with `mayDisturb` where none is found, the mouse wheel.
pub fn scroll(reader: &mut Reader, request: &Request) -> Result<Answer, Failure> {
	let (dx, dy) = (request.dx.unwrap_or(0.0), request.dy.unwrap_or(0.0));
	if dx == 0.0 && dy == 0.0 {
		return Err(failure("bad_request", "say how far to scroll: dx or dy"));
	}
	let target = target(request)?;
	let area = if request.names_element() {
		Some(reader.find(request, &target, &["ScrollArea", "List", "Table", "Outline", "TextArea", "WebArea", "Row", "Cell"])?)
	} else if let (Some(x), Some(y)) = (request.x, request.y) {
		reader.at(&target, (x, y), |item| {
			matches!(item.role, "ScrollArea" | "List" | "Table" | "Outline" | "TextArea" | "WebArea")
		})
	} else {
		None
	};
	let bars = match &area {
		Some(area) => bars_around(reader, area, &target),
		None => {
			let walk = reader.read(&target, false)?;
			walk.found.into_iter().filter(|item| item.role == "ScrollBar").collect()
		}
	};
	let vertical: Option<&Element> = bars.iter().find(|bar| bar.raw.has(state::VERTICAL));
	let horizontal: Option<&Element> = bars.iter().find(|bar| bar.raw.has(state::HORIZONTAL));
	let usable = (dy == 0.0 || vertical.is_some()) && (dx == 0.0 || horizontal.is_some());
	let x = x()?;
	if !usable {
		need_may_disturb(request, "Scrolling here (nothing offers a scroll bar)")?;
		let middle = area
			.as_ref()
			.map(|area| area.frame.middle())
			.or(request.x.zip(request.y))
			.unwrap_or(target.window.whole().middle());
		return guarded(reader, &target, request, |_| {
			with_own_input(&x, &target, |x| wheel(x, target.window.screen(middle), dx, dy))?;
			Ok(fields(json!({ "did": "scrolled with the wheel" })))
		});
	}
	guarded(reader, &target, request, |reader| {
		let bus = atspi::bus()?;
		for (bar, by) in [(vertical, dy), (horizontal, dx)] {
			let Some(bar) = bar.filter(|_| by != 0.0) else { continue };
			go_on(&target)?;
			let now = atspi::value(&bus, &bar.node).ok_or_else(|| failure("no_action", "the scroll bar has no value"))?;
			let (least, most) = atspi::value_bounds(&bus, &bar.node).unwrap_or((f64::MIN, f64::MAX));
			let to = (now + by).clamp(least, most);
			atspi::set_value(&bus, &bar.node, to).map_err(atspi::broke)?;
		}
		let mut did = fields(json!({ "did": "scrolled" }));
		if let Some(area) = &area {
			did.insert("element".into(), json!(reader.fields(area, target.app.pid)));
		}
		Ok(did)
	})
}

/// The scroll bars of `item`: itself, or those directly in it.
fn scroll_bars(reader: &Reader, item: &Element, target: &Target) -> Vec<Element> {
	if item.role == "ScrollBar" {
		return vec![item.clone()];
	}
	let Ok(bus) = atspi::bus() else { return Vec::new() };
	atspi::children(&bus, &item.node)
		.unwrap_or_default()
		.iter()
		.filter(|node| atspi::role_name(&bus, node).is_ok_and(|kind| kind == "scroll bar"))
		.filter_map(|node| reader.single(node, &target.window))
		.filter(|bar| bar.offers.value && !bar.offscreen)
		.collect()
}

/// The scroll bars of what holds `item`: its own, or those of the nearest that has any.
fn bars_around(reader: &Reader, item: &Element, target: &Target) -> Vec<Element> {
	let Ok(bus) = atspi::bus() else { return Vec::new() };
	let mut at = item.clone();
	for _ in 0..8 {
		let bars = scroll_bars(reader, &at, target);
		if !bars.is_empty() {
			return bars;
		}
		let Some(parent) = atspi::parent(&bus, &at.node).and_then(|node| reader.single(&node, &target.window)) else {
			break;
		};
		at = parent;
	}
	Vec::new()
}

/// Turns the mouse wheel at a place on the screen: a notch for every 40 points.
fn wheel(x: &X, at: (i32, i32), dx: f64, dy: f64) -> Result<(), Failure> {
	x.move_pointer(at)?;
	person::sent();
	for (by, less, more) in [(dy, 4, 5), (dx, 6, 7)] {
		let notches = (by.abs() / 40.0).ceil() as u32;
		let button = if by < 0.0 { less } else { more };
		for _ in 0..notches.min(50) {
			turn::go_on()?;
			x.press_button(button, true)?;
			x.press_button(button, false)?;
			person::sent();
			std::thread::sleep(Duration::from_millis(15));
		}
	}
	x.sync();
	Ok(())
}

/// The `close_menu` request: closes what menu of the app is open in a window of its own.
pub fn close_menu(reader: &mut Reader, request: &Request) -> Result<Answer, Failure> {
	let target = target(request)?;
	let x = x()?;
	if !menu_open(&x, &target) {
		return Ok(fields(json!({ "did": "nothing: no menu is open in a window of its own" })).into());
	}
	guarded(reader, &target, request, |_| {
		with_own_input(&x, &target, |x| close_menus(x, &target))?;
		Ok(fields(json!({ "did": "closed the menu" })))
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::apps::Frame;
	use crate::atspi::{Node, States};
	use crate::elements::Offers;

	fn field(value: &str, length: Option<usize>, password: bool) -> Element {
		Element {
			node: Node {
				bus: ":1.1".into(),
				path: "/1".into(),
			},
			role: "TextField",
			kind: "text".into(),
			label: "Name".into(),
			value: value.into(),
			value_length: length,
			frame: Frame::default(),
			states: if password { vec!["password"] } else { Vec::new() },
			raw: States::default(),
			offers: Offers::default(),
			offscreen: false,
		}
	}

	#[test]
	fn what_arrived_is_told() {
		let empty = field("", None, false);
		assert_eq!(arrived(Some(&empty), Some(&field("Tuan", None, false)), "Tuan", true), "yes");
		assert_eq!(arrived(Some(&empty), Some(&field("TUAN", None, false)), "Tuan", true), "changed");
		assert_eq!(arrived(Some(&empty), Some(&empty), "Tuan", false), "unknown");
		assert_eq!(arrived(Some(&empty), None, "Tuan", false), "unknown");
		let secret = field("", Some(2), true);
		assert_eq!(arrived(Some(&secret), Some(&field("", Some(6), true)), "abcd", false), "yes");
		assert_eq!(arrived(Some(&secret), Some(&field("", Some(3), true)), "abcd", false), "changed");
		assert_eq!(arrived(Some(&secret), Some(&field("", Some(4), true)), "abcd", true), "yes");
	}

	#[test]
	fn a_click_needs_may_disturb() {
		let request = Request::default();
		assert_eq!(need_may_disturb(&request, "A click").unwrap_err().code, "may_disturb");
		let allowed = Request {
			may_disturb: true,
			..Default::default()
		};
		assert!(need_may_disturb(&allowed, "A click").is_ok());
	}
}

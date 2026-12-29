//! Keys by the names requests use, as X key symbols, and the modifiers held with them.

use crate::wire::{Failure, failure};

/// Modifiers held with a key.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Modifiers {
	pub shift: bool,
	pub ctrl: bool,
	pub alt: bool,
	pub super_key: bool,
}

/// X's masks of the modifiers in a key event's state.
pub const SHIFT: u16 = 1;
pub const CONTROL: u16 = 4;
pub const ALT: u16 = 8;
pub const SUPER: u16 = 64;

impl Modifiers {
	/// The state of a key event with these held.
	pub fn state(self) -> u16 {
		[
			(self.shift, SHIFT),
			(self.ctrl, CONTROL),
			(self.alt, ALT),
			(self.super_key, SUPER),
		]
		.into_iter()
		.filter_map(|(held, mask)| held.then_some(mask))
		.sum()
	}

	/// The key symbols of the keys to hold, left ones.
	pub fn symbols(self) -> Vec<u32> {
		[
			(self.ctrl, 0xffe3),
			(self.shift, 0xffe1),
			(self.alt, 0xffe9),
			(self.super_key, 0xffeb),
		]
		.into_iter()
		.filter_map(|(held, symbol)| held.then_some(symbol))
		.collect()
	}
}

/// A key with its modifiers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chord {
	/// Its X key symbol.
	pub symbol: u32,
	pub with: Modifiers,
}

/// The keys that have names, with their X key symbols.
const NAMED: [(&str, u32); 31] = [
	("return", 0xff0d),
	("enter", 0xff0d),
	("tab", 0xff09),
	("space", 0x0020),
	("escape", 0xff1b),
	("esc", 0xff1b),
	("backspace", 0xff08),
	("delete", 0xffff),
	("insert", 0xff63),
	("left", 0xff51),
	("right", 0xff53),
	("up", 0xff52),
	("down", 0xff54),
	("home", 0xff50),
	("end", 0xff57),
	("pageup", 0xff55),
	("pagedown", 0xff56),
	("menu", 0xff67),
	("printscreen", 0xff61),
	("f1", 0xffbe),
	("f2", 0xffbf),
	("f3", 0xffc0),
	("f4", 0xffc1),
	("f5", 0xffc2),
	("f6", 0xffc3),
	("f7", 0xffc4),
	("f8", 0xffc5),
	("f9", 0xffc6),
	("f10", 0xffc7),
	("f11", 0xffc8),
	("f12", 0xffc9),
];

/// The modifiers `names` name. `cmd` is Ctrl here: what is Command on a Mac.
fn modifiers(names: &[&str]) -> Result<Modifiers, Failure> {
	let mut with = Modifiers::default();
	for name in names {
		match name.to_lowercase().as_str() {
			"ctrl" | "control" | "cmd" | "command" => with.ctrl = true,
			"shift" => with.shift = true,
			"alt" | "option" => with.alt = true,
			"super" | "win" | "windows" | "meta" => with.super_key = true,
			_ => {
				return Err(failure(
					"bad_request",
					format!("{name} is no modifier: ctrl, shift, alt, super"),
				));
			}
		}
	}
	Ok(with)
}

/// The X key symbol of one character: Latin-1 as it is, anything else in Unicode's range.
pub fn symbol_of(character: char) -> u32 {
	match u32::from(character) {
		code @ (0x20..=0x7e | 0xa0..=0xff) => code,
		code => 0x0100_0000 + code,
	}
}

/// The key and modifiers `text` names: `ctrl+shift+s`, `return`, `alt+left`.
pub fn chord(text: &str) -> Result<Chord, Failure> {
	// The plus key itself ends the chord: `ctrl++`.
	let (names, name) = match text.strip_suffix("+") {
		Some(rest) => (rest.strip_suffix("+").unwrap_or(""), "+"),
		None => text.rsplit_once('+').unwrap_or(("", text)),
	};
	let names: Vec<&str> = names.split('+').filter(|name| !name.is_empty()).collect();
	let with = modifiers(&names)?;
	let wanted = name.to_lowercase();
	if let Some((_, symbol)) = NAMED.iter().find(|(named, _)| *named == wanted) {
		return Ok(Chord { symbol: *symbol, with });
	}
	let mut characters = name.chars();
	if let (Some(character), None) = (characters.next(), characters.next()) {
		// A letter with ctrl is the same key whatever its case; with shift its capital.
		let character = if with.ctrl || with.alt { character.to_ascii_lowercase() } else { character };
		return Ok(Chord {
			symbol: symbol_of(character),
			with,
		});
	}
	let named: Vec<&str> = NAMED.iter().map(|(name, _)| *name).collect();
	Err(failure(
		"bad_request",
		format!("{name} is no key: one character, or {}", named.join(", ")),
	))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn chords_are_read() {
		let save = chord("ctrl+shift+S").unwrap();
		assert_eq!(save.symbol, u32::from('s'));
		assert!(save.with.ctrl && save.with.shift && !save.with.alt);
		assert_eq!(save.with.state(), SHIFT | CONTROL);
		assert_eq!(chord("Return").unwrap().symbol, 0xff0d);
		assert_eq!(chord("cmd+a").unwrap().with.state(), CONTROL);
		assert_eq!(chord("ctrl++").unwrap().symbol, u32::from('+'));
		assert_eq!(chord("A").unwrap().symbol, u32::from('A'));
		assert_eq!(chord("é").unwrap().symbol, 0xe9);
		assert_eq!(chord("ư").unwrap().symbol, 0x0100_01b0);
		assert_eq!(chord("hyper+a").unwrap_err().code, "bad_request");
		assert_eq!(chord("nothing").unwrap_err().code, "bad_request");
	}
}

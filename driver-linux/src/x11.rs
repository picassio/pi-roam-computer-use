//! The X server: which windows there are and whose, which one is in front and which has the keyboard, where the pointer
//! is, how long the person has been idle; a window's pixels, also while others cover it; and the input the driver makes
//! where the caller allows it (XTest).

use std::sync::{Arc, Mutex};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::composite::{self, ConnectionExt as _};
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::xproto::{
	Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, ImageFormat, ImageOrder, KEY_PRESS_EVENT,
	KEY_RELEASE_EVENT, KeyButMask, MapState, Window as Xid,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::{DefaultStream, RustConnection};
use x11rb_protocol::parse_display::parse_display;

use crate::desktop::{self, Desktop, Found};
use crate::wire::{Failure, failure};

x11rb::atom_manager! {
	pub Atoms: AtomsCookie {
		_NET_CLIENT_LIST,
		_NET_CLIENT_LIST_STACKING,
		_NET_ACTIVE_WINDOW,
		_NET_SUPPORTED,
		_NET_WM_PID,
		_NET_WM_NAME,
		_NET_WM_STATE,
		_NET_WM_STATE_HIDDEN,
		_NET_WM_WINDOW_TYPE,
		_NET_WM_WINDOW_TYPE_MENU,
		_NET_WM_WINDOW_TYPE_POPUP_MENU,
		_NET_WM_WINDOW_TYPE_DROPDOWN_MENU,
		_NET_WM_WINDOW_TYPE_COMBO,
		WM_STATE,
		UTF8_STRING,
		AT_SPI_BUS,
	}
}

/// A connection to the desktop's X server.
pub struct X {
	pub conn: RustConnection,
	pub root: Xid,
	pub atoms: Atoms,
	pub desktop: Desktop,
	/// What XTest and the screen saver extension are there for.
	has_xtest: bool,
	has_idle: bool,
	has_composite: bool,
	/// The keyboard's map: the symbols of each key from the first key code.
	keymap: Mutex<Option<Keymap>>,
	/// The windows whose pixels the server keeps for this driver.
	redirected: Mutex<std::collections::HashSet<Xid>>,
}

struct Keymap {
	first: u8,
	per_key: usize,
	symbols: Vec<u32>,
}

static CURRENT: Mutex<Option<Arc<X>>> = Mutex::new(None);

/// The connection to the desktop's X server, made where there is none yet.
pub fn x() -> Result<Arc<X>, Failure> {
	let mut current = CURRENT.lock().unwrap();
	if let Some(x) = current.as_ref() {
		return Ok(x.clone());
	}
	let desktop = match desktop::find() {
		Found::Here(desktop) => desktop,
		Found::Wayland(why) => return Err(failure("unsupported", why)),
		Found::None(why) => return Err(failure("no_desktop", why)),
	};
	let made = Arc::new(connect(desktop)?);
	*current = Some(made.clone());
	Ok(made)
}

/// Forgets the connection after it broke: the next use looks for the desktop again.
pub fn reset() {
	*CURRENT.lock().unwrap() = None;
}

/// What X said went wrong, for a reader; a broken connection is forgotten.
pub fn broke(error: impl std::fmt::Display + IsGone) -> Failure {
	if error.is_gone() {
		reset();
	}
	failure("failed", format!("X11: {error}"))
}

/// Whether an error means the connection is gone.
pub trait IsGone {
	fn is_gone(&self) -> bool;
}

impl IsGone for x11rb::errors::ConnectionError {
	fn is_gone(&self) -> bool {
		true
	}
}

impl IsGone for x11rb::errors::ReplyError {
	fn is_gone(&self) -> bool {
		matches!(self, x11rb::errors::ReplyError::ConnectionError(_))
	}
}

impl IsGone for x11rb::errors::ReplyOrIdError {
	fn is_gone(&self) -> bool {
		!matches!(self, x11rb::errors::ReplyOrIdError::X11Error(_))
	}
}

fn connect(desktop: Desktop) -> Result<X, Failure> {
	let unreachable = |why: String| {
		failure(
			"no_desktop",
			format!("the X display {} can't be reached: {why}", desktop.display),
		)
	};
	let parsed = parse_display(Some(&desktop.display)).map_err(|error| unreachable(error.to_string()))?;
	let mut last = String::from("no way to it");
	let mut made = None;
	for address in parsed.connect_instruction() {
		match DefaultStream::connect(&address) {
			Ok((stream, (family, peer))) => {
				let number = parsed.display.to_string();
				let key = desktop
					.xauthority
					.as_deref()
					.and_then(|file| desktop::cookie(file, family_number(family)?, &peer, &number))
					.unwrap_or_default();
				match RustConnection::connect_to_stream_with_auth_info(stream, parsed.screen.into(), key.0, key.1) {
					Ok(conn) => {
						made = Some(conn);
						break;
					}
					Err(error) => last = error.to_string(),
				}
			}
			Err(error) => last = error.to_string(),
		}
	}
	let conn = made.ok_or_else(|| unreachable(last))?;
	let root = conn.setup().roots[usize::from(parsed.screen).min(conn.setup().roots.len() - 1)].root;
	let atoms = Atoms::new(&conn).map_err(broke)?.reply().map_err(broke)?;
	let has = |name: &'static str| conn.extension_information(name).ok().flatten().is_some();
	let has_composite = has(composite::X11_EXTENSION_NAME)
		&& conn
			.composite_query_version(0, 4)
			.ok()
			.and_then(|cookie| cookie.reply().ok())
			.is_some();
	let has_xtest = has(x11rb::protocol::xtest::X11_EXTENSION_NAME);
	let has_idle = has(x11rb::protocol::screensaver::X11_EXTENSION_NAME);
	Ok(X {
		conn,
		root,
		atoms,
		desktop,
		has_xtest,
		has_idle,
		has_composite,
		keymap: Mutex::new(None),
		redirected: Mutex::new(std::collections::HashSet::new()),
	})
}

/// The number an Xauthority file gives a family of connections.
fn family_number(family: x11rb_protocol::xauth::Family) -> Option<u16> {
	[256, 0, 6, 252, 5]
		.into_iter()
		.find(|&number| x11rb_protocol::xauth::Family::from(number) == family)
}

/// A place on the screen: x, y, width, height in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
	pub x: i32,
	pub y: i32,
	pub width: i32,
	pub height: i32,
}

/// A picture: 4 bytes per pixel, blue, green, red, unused; the top row first.
pub struct Image {
	pub width: u32,
	pub height: u32,
	pub pixels: Vec<u8>,
}

impl X {
	/// The 32-bit numbers of a window's property.
	pub fn numbers(&self, window: Xid, property: Atom) -> Option<Vec<u32>> {
		let reply = self
			.conn
			.get_property(false, window, property, AtomEnum::ANY, 0, 4096)
			.ok()?
			.reply()
			.ok()?;
		reply.value32().map(Iterator::collect)
	}

	/// A window's property as text.
	pub fn text(&self, window: Xid, property: Atom) -> Option<String> {
		let reply = self
			.conn
			.get_property(false, window, property, AtomEnum::ANY, 0, 4096)
			.ok()?
			.reply()
			.ok()?;
		(reply.format == 8 && !reply.value.is_empty()).then(|| String::from_utf8_lossy(&reply.value).into_owned())
	}

	/// Whether the window manager keeps the lists of `_NET_` (EWMH).
	pub fn has_manager(&self) -> bool {
		self.numbers(self.root, self.atoms._NET_SUPPORTED)
			.is_some_and(|supported| supported.contains(&self.atoms._NET_ACTIVE_WINDOW))
	}

	/// The apps' windows, the bottom one first: as the window manager lists them, or without one the server's top windows.
	pub fn clients(&self) -> Vec<Xid> {
		if let Some(stacked) = self.numbers(self.root, self.atoms._NET_CLIENT_LIST_STACKING) {
			return stacked;
		}
		if let Some(listed) = self.numbers(self.root, self.atoms._NET_CLIENT_LIST) {
			return listed;
		}
		let Some(tree) = self
			.conn
			.query_tree(self.root)
			.ok()
			.and_then(|cookie| cookie.reply().ok())
		else {
			return Vec::new();
		};
		tree.children
			.into_iter()
			.filter(|&window| {
				let attributes = self
					.conn
					.get_window_attributes(window)
					.ok()
					.and_then(|cookie| cookie.reply().ok());
				attributes.is_some_and(|attributes| !attributes.override_redirect) && self.pid(window).is_some()
			})
			.collect()
	}

	/// The process a window belongs to, as its app says.
	pub fn pid(&self, window: Xid) -> Option<u32> {
		self.numbers(window, self.atoms._NET_WM_PID)?.first().copied()
	}

	pub fn title(&self, window: Xid) -> String {
		self.text(window, self.atoms._NET_WM_NAME)
			.or_else(|| self.text(window, AtomEnum::WM_NAME.into()))
			.unwrap_or_default()
	}

	/// The class an app gives its windows: `gedit`, `firefox`.
	pub fn class(&self, window: Xid) -> Option<String> {
		let text = self.text(window, AtomEnum::WM_CLASS.into())?;
		let mut parts = text.split('\0').filter(|part| !part.is_empty());
		let instance = parts.next()?.to_owned();
		Some(parts.next().map(str::to_owned).unwrap_or(instance))
	}

	/// Where a window is on the screen, without the frame a window manager draws around it.
	pub fn place(&self, window: Xid) -> Option<Rect> {
		let geometry = self.conn.get_geometry(window).ok()?.reply().ok()?;
		let at = self
			.conn
			.translate_coordinates(window, self.root, 0, 0)
			.ok()?
			.reply()
			.ok()?;
		Some(Rect {
			x: at.dst_x.into(),
			y: at.dst_y.into(),
			width: geometry.width.into(),
			height: geometry.height.into(),
		})
	}

	/// Whether a window is shown: mapped, and not minimized.
	pub fn is_shown(&self, window: Xid) -> bool {
		let viewable = self
			.conn
			.get_window_attributes(window)
			.ok()
			.and_then(|cookie| cookie.reply().ok())
			.is_some_and(|attributes| attributes.map_state == MapState::VIEWABLE);
		let hidden = self
			.numbers(window, self.atoms._NET_WM_STATE)
			.is_some_and(|states| states.contains(&self.atoms._NET_WM_STATE_HIDDEN));
		viewable && !hidden
	}

	/// The window in front, as the window manager says; none without one.
	pub fn active(&self) -> Option<Xid> {
		self.numbers(self.root, self.atoms._NET_ACTIVE_WINDOW)?
			.first()
			.copied()
			.filter(|&window| window != 0)
	}

	/// Where the keyboard's focus is as the server says it: a window, or 0 (none) and 1 (where the pointer is).
	pub fn focus(&self) -> Option<Xid> {
		Some(self.conn.get_input_focus().ok()?.reply().ok()?.focus)
	}

	/// Puts the keyboard's focus back where `focus` said it was.
	pub fn set_focus(&self, focus: Xid) -> Result<(), Failure> {
		self.conn
			.set_input_focus(x11rb::protocol::xproto::InputFocus::POINTER_ROOT, focus, 0u32)
			.map_err(broke)?;
		self.conn.flush().map_err(broke)
	}

	/// The app's window that has the keyboard's focus.
	pub fn focused(&self) -> Option<Xid> {
		let focus = self.focus()?;
		// None and PointerRoot.
		if focus <= 1 {
			return None;
		}
		self.client_of(focus)
	}

	/// The app's window `window` is in, or is: its own or an ancestor that has a process, else one in the frame it is.
	pub fn client_of(&self, window: Xid) -> Option<Xid> {
		let mut at = window;
		loop {
			if self.pid(at).is_some() {
				return Some(at);
			}
			let tree = self.conn.query_tree(at).ok()?.reply().ok()?;
			if tree.parent == self.root || tree.parent == 0 {
				return self.client_inside(at, 3);
			}
			at = tree.parent;
		}
	}

	/// The first window with a process in `window`, at most `depth` deep.
	fn client_inside(&self, window: Xid, depth: usize) -> Option<Xid> {
		if self.pid(window).is_some() {
			return Some(window);
		}
		if depth == 0 {
			return None;
		}
		let tree = self.conn.query_tree(window).ok()?.reply().ok()?;
		tree.children
			.into_iter()
			.find_map(|child| self.client_inside(child, depth - 1))
	}

	/// The menus shown on the screen and the processes they belong to, where those say.
	pub fn menus(&self) -> Vec<(Xid, Option<u32>)> {
		let Some(tree) = self
			.conn
			.query_tree(self.root)
			.ok()
			.and_then(|cookie| cookie.reply().ok())
		else {
			return Vec::new();
		};
		let kinds = [
			self.atoms._NET_WM_WINDOW_TYPE_MENU,
			self.atoms._NET_WM_WINDOW_TYPE_POPUP_MENU,
			self.atoms._NET_WM_WINDOW_TYPE_DROPDOWN_MENU,
			self.atoms._NET_WM_WINDOW_TYPE_COMBO,
		];
		tree.children
			.into_iter()
			.filter(|&window| {
				let attributes = self
					.conn
					.get_window_attributes(window)
					.ok()
					.and_then(|cookie| cookie.reply().ok());
				attributes.is_some_and(|attributes| {
					attributes.override_redirect && attributes.map_state == MapState::VIEWABLE
				})
			})
			.filter(|&window| {
				self.numbers(window, self.atoms._NET_WM_WINDOW_TYPE)
					.is_some_and(|types| types.iter().any(|kind| kinds.contains(kind)))
			})
			.map(|window| (window, self.pid(window)))
			.collect()
	}

	/// Where the pointer is on the screen, and whether a button is held.
	pub fn pointer(&self) -> Option<((i32, i32), bool, Xid)> {
		let reply = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
		let held =
			u16::from(reply.mask) & u16::from(KeyButMask::BUTTON1 | KeyButMask::BUTTON2 | KeyButMask::BUTTON3) != 0;
		Some(((reply.root_x.into(), reply.root_y.into()), held, reply.child))
	}

	/// How long ago the last input came, the person's or this driver's; nothing where the server does not tell.
	pub fn idle_ms(&self) -> Option<u32> {
		if !self.has_idle {
			return None;
		}
		let reply = self.conn.screensaver_query_info(self.root).ok()?.reply().ok()?;
		Some(reply.ms_since_user_input)
	}

	/// A window's pixels as they are, whatever covers it: from the picture the server keeps of it (Composite).
	pub fn capture(&self, window: Xid) -> Result<Image, Failure> {
		if !self.has_composite {
			return Err(failure(
				"unsupported",
				"the X server has no Composite extension: no picture of a covered window",
			));
		}
		let place = self
			.place(window)
			.ok_or_else(|| failure("gone", "the window is gone"))?;
		// Automatic: the server still draws it on the screen as before. Several programs may ask that of one window. What
		// was covered is drawn by the app once it is told: the first time it gets a moment for that.
		if self.redirected.lock().unwrap().insert(window) {
			self.conn
				.composite_redirect_window(window, composite::Redirect::AUTOMATIC)
				.map_err(broke)?;
			self.sync();
			std::thread::sleep(std::time::Duration::from_millis(300));
		}
		let pixmap = self.conn.generate_id().map_err(broke)?;
		self.conn
			.composite_name_window_pixmap(window, pixmap)
			.map_err(broke)?
			.check()
			.map_err(|_| failure("not_on_screen", "the window is not shown: X keeps no picture of it"))?;
		let (width, height) = (place.width.max(1) as u16, place.height.max(1) as u16);
		let mut pixels = Vec::with_capacity(usize::from(width) * usize::from(height) * 4);
		let mut row = 0u16;
		let mut failed = None;
		// In strips: one reply of a large window could be larger than the server sends at once.
		while row < height && failed.is_none() {
			let rows = (height - row).min(128);
			match self
				.conn
				.get_image(ImageFormat::Z_PIXMAP, pixmap, 0, row as i16, width, rows, !0)
				.map_err(broke)
				.and_then(|cookie| cookie.reply().map_err(broke))
			{
				Ok(image) => {
					let wanted = usize::from(width) * usize::from(rows) * 4;
					if image.data.len() < wanted {
						failed = Some(failure(
							"unsupported",
							format!(
								"a picture of depth {} with {} bytes for {wanted}",
								image.depth,
								image.data.len()
							),
						));
					} else {
						pixels.extend_from_slice(&image.data[..wanted]);
					}
				}
				Err(error) => failed = Some(error),
			}
			row += rows;
		}
		let _ = self.conn.free_pixmap(pixmap);
		let _ = self.conn.flush();
		if let Some(failed) = failed {
			return Err(failed);
		}
		if self.conn.setup().image_byte_order != ImageOrder::LSB_FIRST {
			for pixel in pixels.as_chunks_mut::<4>().0 {
				pixel.reverse();
			}
		}
		Ok(Image {
			width: width.into(),
			height: height.into(),
			pixels,
		})
	}

	/// Asks the window manager to bring a window to the front with the keyboard.
	pub fn activate(&self, window: Xid) -> Result<(), Failure> {
		if self.has_manager() {
			let event = ClientMessageEvent::new(32, window, self.atoms._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0]);
			let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
			self.conn.send_event(false, self.root, mask, event).map_err(broke)?;
		} else {
			self.conn
				.set_input_focus(x11rb::protocol::xproto::InputFocus::PARENT, window, 0u32)
				.map_err(broke)?;
		}
		self.conn.flush().map_err(broke)
	}

	/// The key code and modifiers that type key symbol `symbol` on this keyboard; nothing where no key has it.
	pub fn key_for(&self, symbol: u32) -> Option<(u8, u16)> {
		let mut keymap = self.keymap.lock().unwrap();
		if keymap.is_none() {
			let setup = self.conn.setup();
			let count = setup.max_keycode - setup.min_keycode + 1;
			let reply = self
				.conn
				.get_keyboard_mapping(setup.min_keycode, count)
				.ok()?
				.reply()
				.ok()?;
			*keymap = Some(Keymap {
				first: setup.min_keycode,
				per_key: usize::from(reply.keysyms_per_keycode),
				symbols: reply.keysyms,
			});
		}
		let keymap = keymap.as_ref()?;
		let shift = u16::from(KeyButMask::SHIFT);
		keymap
			.symbols
			.chunks(keymap.per_key.max(1))
			.enumerate()
			.find_map(|(at, symbols)| {
				let level = symbols.iter().take(2).position(|&one| one == symbol)?;
				Some((keymap.first + at as u8, if level == 1 { shift } else { 0 }))
			})
	}

	fn need_xtest(&self) -> Result<(), Failure> {
		if self.has_xtest {
			Ok(())
		} else {
			Err(failure("unsupported", "the X server has no XTest extension"))
		}
	}

	/// A key of the keyboard pressed or let go, as if by the person (XTest): it goes to the window with the focus.
	pub fn press_key(&self, code: u8, down: bool) -> Result<(), Failure> {
		self.need_xtest()?;
		let kind = if down { KEY_PRESS_EVENT } else { KEY_RELEASE_EVENT };
		self.conn
			.xtest_fake_input(kind, code, 0, self.root, 0, 0, 0)
			.map_err(broke)?;
		self.conn.flush().map_err(broke)
	}

	/// A button of the mouse pressed or let go where the pointer is (XTest); 4 to 7 scroll.
	pub fn press_button(&self, button: u8, down: bool) -> Result<(), Failure> {
		self.need_xtest()?;
		let kind = if down {
			x11rb::protocol::xproto::BUTTON_PRESS_EVENT
		} else {
			x11rb::protocol::xproto::BUTTON_RELEASE_EVENT
		};
		self.conn
			.xtest_fake_input(kind, button, 0, self.root, 0, 0, 0)
			.map_err(broke)?;
		self.conn.flush().map_err(broke)
	}

	/// Moves the pointer to a place on the screen (XTest).
	pub fn move_pointer(&self, (x, y): (i32, i32)) -> Result<(), Failure> {
		self.need_xtest()?;
		let clamp = |at: i32| at.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
		self.conn
			.xtest_fake_input(
				x11rb::protocol::xproto::MOTION_NOTIFY_EVENT,
				0,
				0,
				self.root,
				clamp(x),
				clamp(y),
				0,
			)
			.map_err(broke)?;
		self.conn.flush().map_err(broke)
	}

	/// Waits until the server has done all that was sent.
	pub fn sync(&self) {
		let _ = self.conn.get_input_focus().map(|cookie| cookie.reply());
	}

	/// The accessibility bus's address the desktop put on its root window.
	pub fn accessibility_bus(&self) -> Option<String> {
		self.text(self.root, self.atoms.AT_SPI_BUS)
	}
}

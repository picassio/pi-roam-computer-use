// What goes over the driver's streams, both ways: binary frames (`protocol.ts` is the other side).
//
//   u32 length of what follows, little endian | u8 kind, its high bit set while more of the message follows |
//   u32 id of the request or stream | the body
//
// Requests, answers and events are JSON; pictures are raw bytes. A long message goes in pieces, and a short one never
// waits for the rest of a long one. Logs go to stderr alone.
import Foundation

/// The protocol's version, in the first message: `PROTOCOL` in `protocol.ts` is the plugin's.
let protocolVersion = 2

/// The driver's version, the tag of its release: a new one for every change of the driver.
let driverVersion = "driver-v7-pp.1"

enum Kind: UInt8 {
	case hello = 1
	case request = 2
	case answer = 3
	case failure = 4
	/// A picture's bytes, sent before the answer that describes it.
	case bytes = 5
	case event = 6
	case video = 7
	case still = 8
	case input = 9
	case feedback = 10
}

/// The most a frame carries, and the size of a long message's pieces.
let mostInFrame = 1 << 20
private let piece = 64 << 10
private let more: UInt8 = 0x80

/// A request: `do` and the fields its action takes.
struct Request: Decodable {
	let `do`: String
	/// An app: its bundle id, its name or its process id.
	var app: String?
	/// A window: its number, or a part of its title.
	var window: WindowName?
	/// An element: a reference from an earlier answer, or its label and role.
	var ref: String?
	var label: String?
	var role: String?
	/// A point in the window, in its points.
	var x: Double?
	var y: Double?
	var text: String?
	var replace: Bool?
	/// A key with its modifiers: `cmd+shift+s`.
	var key: String?
	/// An item of the menu bar: `File > Save`.
	var menu: String?
	var button: String?
	var count: Int?
	var dx: Double?
	var dy: Double?
	var limit: Int?
	var offscreen: Bool?
	/// What comes back with an action: `changes` or `screenshot`.
	var see: String?
	/// The longest edge of a picture, in pixels.
	var size: Int?
	/// The part of a window a picture shows, in the window's points: x, y, width, height.
	var region: [Double]?
	var settings: Bool?
	/// The live view: which display, the codecs the viewer decodes, the size it shows in pixels, the stream to end.
	var display: Int?
	var codecs: [String]?
	var width: Int?
	var height: Int?
	var stream: UInt32?
	/// Whether the viewer of `stream` controls the screen from now on.
	var on: Bool?
	/// The request a `cancel` takes back.
	var request: UInt32?
	/// Opens an element's context menu instead of pressing it.
	var contextMenu: Bool?
	/// The item to take of the menu an action opens: `Green`, `Font > Bold`.
	var choose: String?
	/// The caller accepts what the person at the Mac notices: a click brings the window above others, an open menu takes
	/// the keyboard until it closes.
	var mayDisturb: Bool?

	/// Refuses numbers no screen has and no caller means: past here every one of them fits what it is turned into, and no
	/// action takes longer than a few seconds.
	func check() throws {
		let places = [x, y].compactMap { $0 } + (region ?? [])
		let whole: [(Int?, ClosedRange<Int>)] = [
			(count, 1...100), (limit, 1...5000), (size, 64...4096), (width, 0...65_535), (height, 0...65_535),
			(display, 0...Int(UInt32.max)),
		]
		guard places.allSatisfy({ abs($0) <= 100_000 }), [dx, dy].allSatisfy({ abs($0 ?? 0) <= mostScroll }),
			whole.allSatisfy({ number, range in number.map(range.contains) ?? true }),
			(text ?? "").utf16.count <= 100_000
		else { throw Failure("bad_request", "a number is out of range, or the text is too long") }
	}
}

/// What names a window: its number, also as text, or a part of its title.
struct WindowName: Decodable {
	let text: String
	init(from decoder: Decoder) throws {
		let value = try decoder.singleValueContainer()
		if let number = try? value.decode(Int.self) { text = String(number) } else { text = try value.decode(String.self) }
	}
}

/// The farthest one request scrolls, in points.
let mostScroll = 10_000.0

/// JSON fields of an answer.
typealias Fields = [String: Any]

/// An answer: its fields, and the bytes of its picture.
struct Answer {
	var fields: Fields
	var bytes: Data?
	init(_ fields: Fields, bytes: Data? = nil) {
		self.fields = fields
		self.bytes = bytes
	}
}

/// Why a request was refused: a code for programs, words for a reader, and more fields where they help.
struct Failure: Error {
	let code: String
	let message: String
	let more: Fields
	init(_ code: String, _ message: String, _ more: Fields = [:]) {
		self.code = code
		self.message = message
		self.more = more
	}
	var fields: Fields { more.merging(["code": code, "message": message]) { _, own in own } }
}

/// Sends messages: a thread of its own writes them piece by piece, the shortest message's pieces first.
final class Output {
	private struct Message {
		let kind: Kind
		let id: UInt32
		var rest: Data
		/// A piece of it is out: the rest has to follow.
		var begun = false
		/// Messages of one lane keep their order: a request's answer comes after its picture's bytes.
		var lane: UInt64 {
			let own = [.bytes, .answer, .failure].contains(kind) ? 0 : UInt64(kind.rawValue)
			return own << 32 | UInt64(id)
		}
	}
	private var waiting: [Message] = []
	private let changed = NSCondition()

	func start() { Thread.detachNewThread { [self] in while true { writePiece(next()) } } }

	func send(_ kind: Kind, _ id: UInt32, _ body: Data) {
		changed.lock()
		waiting.append(Message(kind: kind, id: id, rest: body))
		changed.signal()
		changed.unlock()
	}

	func send(_ kind: Kind, _ id: UInt32, _ fields: Fields) {
		guard let body = try? JSONSerialization.data(withJSONObject: fields, options: [.withoutEscapingSlashes]) else {
			return
		}
		send(kind, id, body)
	}

	/// Takes back the pictures of stream `id` that are not on their way yet.
	func forget(_ id: UInt32) {
		changed.lock()
		waiting.removeAll { $0.id == id && [.video, .still].contains($0.kind) && !$0.begun }
		changed.unlock()
	}

	/// The next piece: only the first message of each lane may go.
	private func next() -> (Kind, UInt32, Data, Bool) {
		changed.lock()
		defer { changed.unlock() }
		while waiting.isEmpty { changed.wait() }
		var seen: Set<UInt64> = []
		let first = waiting.indices.filter { seen.insert(waiting[$0].lane).inserted }
		let at = first.min { waiting[$0].rest.count < waiting[$1].rest.count }!
		let message = waiting[at]
		let body = message.rest.prefix(piece)
		if body.count == message.rest.count {
			waiting.remove(at: at)
			return (message.kind, message.id, Data(body), false)
		}
		waiting[at].rest = message.rest.dropFirst(piece)
		waiting[at].begun = true
		return (message.kind, message.id, Data(body), true)
	}

	private func writePiece(_ frame: (kind: Kind, id: UInt32, body: Data, more: Bool)) {
		var data = Data(capacity: frame.body.count + 9)
		append(UInt32(frame.body.count + 5), to: &data)
		data.append(frame.kind.rawValue | (frame.more ? more : 0))
		append(frame.id, to: &data)
		data.append(frame.body)
		writeAll(data)
	}
}

let output = Output()

func append<T: FixedWidthInteger>(_ value: T, to data: inout Data) {
	withUnsafeBytes(of: value.littleEndian) { data.append(contentsOf: $0) }
}

private func writeAll(_ data: Data) {
	data.withUnsafeBytes { buffer in
		var sent = 0
		while sent < buffer.count {
			let count = Darwin.write(STDOUT_FILENO, buffer.baseAddress! + sent, buffer.count - sent)
			if count < 0 && errno == EINTR { continue }
			// Nobody reads any more.
			if count <= 0 { exit(0) }
			sent += count
		}
	}
}

/// Reads `count` bytes of the input; nothing once it ended.
private func readAll(_ count: Int) -> Data? {
	var data = Data(count: count)
	let whole = data.withUnsafeMutableBytes { buffer -> Bool in
		var have = 0
		while have < count {
			let got = Darwin.read(STDIN_FILENO, buffer.baseAddress! + have, count - have)
			if got < 0 && errno == EINTR { continue }
			if got <= 0 { return false }
			have += got
		}
		return true
	}
	return whole ? data : nil
}

/// The most a message put together from its pieces may be, and how many may be unfinished at once.
private let mostInMessage = 1 << 20
private let mostUnfinished = 8

/// Reads messages until the input ends or breaks the protocol, and hands each to `take`, whole.
func readMessages(_ take: (_ kind: UInt8, _ id: UInt32, _ body: Data) -> Void) {
	var unfinished: [UInt64: Data] = [:]
	let broken = { (what: String) in
		FileHandle.standardError.write(Data("computer use: \(what): the input is broken\n".utf8))
	}
	while let head = readAll(4) {
		let length = Int(head.withUnsafeBytes { UInt32(littleEndian: $0.loadUnaligned(as: UInt32.self)) })
		guard length >= 5, length <= mostInFrame else { return broken("a frame of \(length) bytes") }
		guard let frame = readAll(length) else { return }
		let id = frame.withUnsafeBytes { UInt32(littleEndian: $0.loadUnaligned(fromByteOffset: 1, as: UInt32.self)) }
		let kind = frame[0] & ~more
		let key = UInt64(kind) << 32 | UInt64(id)
		let body = (unfinished[key] ?? Data()) + frame.subdata(in: 5..<length)
		guard body.count <= mostInMessage else { return broken("a message of more than \(mostInMessage) bytes") }
		guard frame[0] & more != 0 else {
			unfinished[key] = nil
			take(kind, id, body)
			continue
		}
		unfinished[key] = body
		guard length > 5, unfinished.count <= mostUnfinished else { return broken("messages without end") }
	}
}

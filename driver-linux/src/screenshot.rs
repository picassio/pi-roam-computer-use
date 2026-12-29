//! Pictures of one window, also while others cover it; never of the whole screen.

use serde_json::json;

use crate::apps::{Frame, Target, target};
use crate::wire::{Answer, Failure, Request, failure, fields};
use crate::x11::{Image, x};

/// The longest edge a model takes without scaling a picture down itself.
const LONGEST_EDGE: u32 = 1568;

/// The `screenshot` request.
pub fn screenshot(request: &Request) -> Result<Answer, Failure> {
	picture(&target(request)?, request)
}

/// A picture of a target's window as PNG, one pixel per point unless that is too large.
pub fn picture(target: &Target, request: &Request) -> Result<Answer, Failure> {
	let window = &target.window;
	if !window.on_screen {
		let why = "this window is minimized or not shown: X keeps no picture of it";
		return Err(failure("not_on_screen", why));
	}
	let whole = window.whole();
	let part = match request.region.as_deref() {
		None => whole,
		Some(&[x, y, width, height]) => Frame { x, y, width, height }.inside(&whole),
		Some(_) => return Err(failure("bad_request", "a region is x, y, width, height")),
	};
	if part.width < 1.0 || part.height < 1.0 {
		return Err(failure("bad_request", "the region is outside the window"));
	}
	let most = f64::from(request.size.unwrap_or(LONGEST_EDGE).clamp(64, 4096));
	let scale = f64::min(1.0, most / part.width.max(part.height));
	let image = x()?.capture(window.xid)?;
	let size = [part.width, part.height].map(|points| ((points * scale).round() as u32).max(1));
	let pixels = scaled(&image, &part, size);
	let bytes = png(&pixels, size)?;
	let described = json!({
		"window": window.fields(), "mimeType": "image/png", "width": size[0], "height": size[1],
		"region": part.numbers(), "pixelsPerPoint": scale,
	});
	Ok(Answer {
		fields: fields(described),
		bytes: Some(bytes),
	})
}

/// The part `part` of `image` at `size`, as red, green, blue: each pixel the average of those it covers.
fn scaled(image: &Image, part: &Frame, [width, height]: [u32; 2]) -> Vec<u8> {
	let mut out = Vec::with_capacity((width * height * 3) as usize);
	let (step_x, step_y) = (part.width / f64::from(width), part.height / f64::from(height));
	let pixel = |x: u32, y: u32| -> [u32; 3] {
		let x = x.min(image.width.saturating_sub(1));
		let y = y.min(image.height.saturating_sub(1));
		let at = ((y * image.width + x) * 4) as usize;
		let bgr = image.pixels.get(at..at + 3).unwrap_or(&[0, 0, 0]);
		[bgr[2].into(), bgr[1].into(), bgr[0].into()]
	};
	for row in 0..height {
		let top = part.y + f64::from(row) * step_y;
		let (y0, y1) = (
			top.floor() as u32,
			((top + step_y).ceil() as u32).max(top.floor() as u32 + 1),
		);
		for column in 0..width {
			let left = part.x + f64::from(column) * step_x;
			let (x0, x1) = (
				left.floor() as u32,
				((left + step_x).ceil() as u32).max(left.floor() as u32 + 1),
			);
			let mut sum = [0u32; 3];
			let mut count = 0;
			for y in y0..y1 {
				for x in x0..x1 {
					let [red, green, blue] = pixel(x, y);
					sum[0] += red;
					sum[1] += green;
					sum[2] += blue;
					count += 1;
				}
			}
			out.extend(sum.map(|total| (total / count.max(1)) as u8));
		}
	}
	out
}

fn png(rgb: &[u8], [width, height]: [u32; 2]) -> Result<Vec<u8>, Failure> {
	let mut bytes = Vec::new();
	let mut encoder = png::Encoder::new(&mut bytes, width, height);
	encoder.set_color(png::ColorType::Rgb);
	encoder.set_depth(png::BitDepth::Eight);
	let failed = |error: png::EncodingError| failure("failed", format!("the picture could not be made: {error}"));
	let mut writer = encoder.write_header().map_err(failed)?;
	writer.write_image_data(rgb).map_err(failed)?;
	writer.finish().map_err(failed)?;
	Ok(bytes)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_picture_is_cut_and_made_smaller() {
		// 4 by 2: blue, green, red, white above; black below.
		let mut pixels = Vec::new();
		for bgr in [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]] {
			pixels.extend_from_slice(&bgr);
			pixels.push(0);
		}
		pixels.extend(std::iter::repeat_n(0, 16));
		let image = Image {
			width: 4,
			height: 2,
			pixels,
		};
		let whole = Frame {
			x: 0.0,
			y: 0.0,
			width: 4.0,
			height: 2.0,
		};
		assert_eq!(&scaled(&image, &whole, [4, 2])[..6], [0, 0, 255, 0, 255, 0]);
		let right = Frame {
			x: 2.0,
			y: 0.0,
			width: 2.0,
			height: 1.0,
		};
		assert_eq!(scaled(&image, &right, [2, 1]), [255, 0, 0, 255, 255, 255]);
		assert_eq!(scaled(&image, &right, [1, 1]), [255, 127, 127]);
		let encoded = png(&scaled(&image, &whole, [4, 2]), [4, 2]).unwrap();
		assert_eq!(&encoded[1..4], b"PNG");
	}
}

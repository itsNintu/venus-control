//! The camera's video as pictures no larger than the panel shows them.
//!
//! A frame is reduced while it is decoded, so a 4K stream costs little more
//! than the picture on screen, and what is then still much larger than it is
//! shown is brought down to that size before it is compressed. The interface
//! only ever receives a JPEG made here, never bytes from the camera, and one
//! picture at a time: the next frame is not touched until the last one has
//! been drawn.

use crate::{
    device::Device,
    i18n::tr,
    v4l2::{self, PixFormat},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    fs::OpenOptions,
    io, mem,
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::OpenOptionsExt,
    },
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use turbojpeg::{
    Colorspace, Compressor, Decompressor, Image, PixelFormat, ScalingFactor, Subsamp, YuvImage,
};

/// The largest picture the interface accepts.
pub const LIMIT: usize = 512 * 1024;
/// The picture size until the interface says how large it draws it.
pub const SIZE: (u32, u32) = (768, 432);

const EDGE: usize = 4096;
// No frame of more bytes than this is looked at.
const MOST: usize = 64 * 1024 * 1024;
const QUALITIES: [i32; 2] = [80, 60];
// The sizes a frame can be decoded at. Seven eighths is left out: the
// decoder has no fast path for it, so the whole frame is ready sooner.
const EIGHTHS: [usize; 7] = [1, 2, 3, 4, 5, 6, 8];

/// Keep a requested picture size within what a preview needs.
pub fn bounded(width: u32, height: u32) -> (u32, u32) {
    (width.clamp(160, 1440), height.clamp(90, 1080))
}

// The size at which a picture fills the wanted box without being cropped,
// and never more than its own. A box of no width or height is taken for the
// smallest there is, so that no side of the answer is ever nothing.
fn fit(source: (usize, usize), want: (u32, u32)) -> (usize, usize) {
    let (width, height) = source;
    let (wide, tall) = ((want.0 as usize).max(1), (want.1 as usize).max(1));
    if width * tall >= wide * height {
        (
            wide.min(width),
            (wide * height).div_ceil(width).clamp(1, height),
        )
    } else {
        (
            (tall * width).div_ceil(height).clamp(1, width),
            tall.min(height),
        )
    }
}

struct Plane<'a> {
    data: &'a [u8],
    stride: usize,
    first: usize,
    step: usize,
}

// Make each output sample the average of four spread over its block of the
// source, so the work follows the size of the picture and not of the frame.
// A block of one sample is a copy and a block of two by two an exact average.
fn shrink(plane: &Plane, block: (usize, usize), size: (usize, usize), out: &mut [u8]) {
    if block == (1, 1) && plane.step != 1 {
        return apart(plane, size, out);
    }
    let (left, right) = (block.0 / 4 * plane.step, block.0 * 3 / 4 * plane.step);
    let (upper, lower) = (block.1 / 4, block.1 * 3 / 4);
    let step = block.0 * plane.step;
    for (y, row) in out.chunks_exact_mut(size.0).take(size.1).enumerate() {
        let top = &plane.data[(y * block.1 + upper) * plane.stride + plane.first..];
        let bottom = &plane.data[(y * block.1 + lower) * plane.stride + plane.first..];
        if block == (1, 1) && plane.step == 1 {
            row.copy_from_slice(&top[..size.0]);
            continue;
        }
        for (x, value) in row.iter_mut().enumerate() {
            let (near, far) = (x * step + left, x * step + right);
            let sum = u16::from(top[near])
                + u16::from(top[far])
                + u16::from(bottom[near])
                + u16::from(bottom[far]);
            *value = ((sum + 2) / 4) as u8;
        }
    }
}

// The samples of a plane which lie among others, as they are.
fn apart(plane: &Plane, size: (usize, usize), out: &mut [u8]) {
    for (y, row) in out.chunks_exact_mut(size.0).take(size.1).enumerate() {
        let samples = plane.data[y * plane.stride + plane.first..]
            .iter()
            .step_by(plane.step);
        for (value, &sample) in row.iter_mut().zip(samples) {
            *value = sample;
        }
    }
}

// Where an output sample falls among those it is made from: the first of
// the two nearest, and how far it lies towards the second in 256ths. The
// picture has `scale.0` samples for every `scale.1` it is to have, and the
// plane `count` of its own.
fn between(index: usize, scale: (usize, usize), count: usize) -> (usize, u16) {
    let (from, to) = (scale.0 as u64, scale.1 as u64);
    let place = ((2 * index as u64 + 1) * from * 128 / to).saturating_sub(128);
    let first = ((place / 256) as usize).min(count - 1);
    let part = if first + 1 < count { place % 256 } else { 0 };
    (first, part as u16)
}

fn mix(first: u8, second: u8, part: u16) -> u8 {
    ((u16::from(first) * (256 - part) + u16::from(second) * part + 128) >> 8) as u8
}

// Make each output sample from the two nearest it across and down, as a
// screen does when it draws a picture smaller. `scale` is the size of the
// picture before and after, and every plane of it is reduced by that much,
// whatever the plane holds: colour reaches past a picture which is not a
// whole number of its samples wide or high. A plane of the same size is a
// copy, and one of twice the size the average of each four to within a level.
fn blend(
    plane: &[u8],
    stride: usize,
    extent: (usize, usize),
    scale: ((usize, usize), (usize, usize)),
    size: (usize, usize),
    out: &mut [u8],
) {
    let (from, to) = scale;
    let columns: Vec<_> = (0..size.0)
        .map(|x| between(x, (from.0, to.0), extent.0))
        .collect();
    // One row of the plane at the height of each output row, and its last
    // sample once more for the column which has no second.
    let mut level = vec![0; extent.0 + 1];
    for (y, row) in out.chunks_exact_mut(size.0).take(size.1).enumerate() {
        let (first, part) = between(y, (from.1, to.1), extent.1);
        let upper = &plane[first * stride..][..extent.0];
        let lower = &plane[(first + usize::from(part > 0)) * stride..][..extent.0];
        for ((value, &above), &below) in level.iter_mut().zip(upper).zip(lower) {
            *value = mix(above, below, part);
        }
        level[extent.0] = level[extent.0 - 1];
        for (value, &(first, part)) in row.iter_mut().zip(&columns) {
            *value = mix(level[first], level[first + 1], part);
        }
    }
}

// What pads a luma plane out to whole chroma samples is no part of the
// picture, and a decoder leaves there whatever it had. It is compressed
// together with the picture's last column and row all the same, so it is
// given their shades, the way a compressor fills the rest of its blocks.
fn edged(luma: &mut [u8], stride: usize, size: (usize, usize)) {
    let (width, height) = size;
    for row in luma.chunks_exact_mut(stride).take(height) {
        let last = row[width - 1];
        row[width..].fill(last);
    }
    let (picture, below) = luma.split_at_mut(height * stride);
    for row in below.chunks_exact_mut(stride) {
        row.copy_from_slice(&picture[(height - 1) * stride..]);
    }
}

/// Why a frame from the camera gave no picture.
#[derive(Debug, PartialEq)]
pub enum Skipped {
    /// It is not a frame of the stream's format which can be shown.
    Unreadable,
    /// It was read, but no picture of it is small enough to send.
    Oversize,
}

/// Turns camera frames into pictures for the interface.
pub struct Transcoder {
    encoder: Compressor,
    pixels: Vec<u8>,
    smaller: Vec<u8>,
    trimmed: bool,
    picture: Vec<u8>,
}

impl Transcoder {
    pub fn new() -> Option<Self> {
        Some(Self {
            encoder: Compressor::new().ok()?,
            pixels: Vec::new(),
            smaller: Vec::new(),
            trimmed: false,
            picture: Vec::new(),
        })
    }

    /// One frame in the stream's format as a JPEG which fills `want`, or
    /// why there is no picture of it.
    pub fn frame(
        &mut self,
        format: &PixFormat,
        data: &[u8],
        want: (u32, u32),
    ) -> Result<&[u8], Skipped> {
        let (size, subsamp) = self.planes(format, data, want).ok_or(Skipped::Unreadable)?;
        let length = self.encode(size, subsamp).ok_or(Skipped::Oversize)?;
        Ok(&self.picture[..length])
    }

    // The frame as colour planes in `pixels`, no larger than the picture
    // needs them: their size and how the colours are sampled.
    fn planes(
        &mut self,
        format: &PixFormat,
        data: &[u8],
        want: (u32, u32),
    ) -> Option<((usize, usize), Subsamp)> {
        // A frame is decoded over the one before it, as that one was decoded
        // and not as it was then made smaller: a decoder can stop at a damaged
        // frame and still call it decoded, and what it did not write shows
        // what was there.
        if mem::take(&mut self.trimmed) {
            mem::swap(&mut self.pixels, &mut self.smaller);
        }
        let (width, height) = (format.width as usize, format.height as usize);
        if data.is_empty() || data.len() > MOST || width > EDGE || height > EDGE {
            return None;
        }
        if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
            return None;
        }
        match format.pixelformat {
            v4l2::MJPEG => self.compressed(data, want),
            v4l2::NV12 | v4l2::YUYV => self.raw(format, data, want),
            _ => None,
        }
    }

    // The decoder itself produces the smaller picture, in the camera's own
    // colour planes, which are compressed again without a colour conversion.
    fn compressed(&mut self, data: &[u8], want: (u32, u32)) -> Option<((usize, usize), Subsamp)> {
        // Cameras pad and truncate frames: show what arrived, as before. A
        // decoder which has read one frame cannot tell a later frame without
        // a header from a damaged one, so each frame gets its own.
        let mut decoder = Decompressor::new().ok()?;
        decoder.set_accept_warnings(true);
        decoder.set_scan_limit(8).ok()?;
        let header = decoder.read_header(data).ok()?;
        let (width, height) = (header.width, header.height);
        if width == 0 || height == 0 || width > EDGE || height > EDGE || header.is_lossless {
            return None;
        }
        if !matches!(header.colorspace, Colorspace::YCbCr | Colorspace::Gray) {
            return None;
        }
        let need = fit((width, height), want);
        let factor = EIGHTHS
            .iter()
            .map(|&eighths| ScalingFactor::new(eighths, 8))
            .find(|factor| factor.scale(width) >= need.0 && factor.scale(height) >= need.1)
            .unwrap_or(ScalingFactor::ONE);
        decoder.set_scaling_factor(factor).ok()?;
        let (width, height) = (factor.scale(width), factor.scale(height));
        self.pixels.resize(
            turbojpeg::yuv_pixels_len(width, 1, height, header.subsamp).ok()?,
            0,
        );
        let planes = YuvImage {
            pixels: &mut self.pixels[..],
            width,
            align: 1,
            height,
            subsamp: header.subsamp,
        };
        let (wide, tall) = (planes.y_width(), planes.y_height());
        decoder.decompress_to_yuv(data, planes).ok()?;
        edged(&mut self.pixels[..wide * tall], wide, (width, height));
        let size = self.trim((width, height), header.subsamp, need)?;
        Some((size, header.subsamp))
    }

    // An uncompressed frame is reduced in the camera's own planes, which are
    // then adjusted to the range and colour matrix a JPEG is defined in.
    fn raw(
        &mut self,
        format: &PixFormat,
        data: &[u8],
        want: (u32, u32),
    ) -> Option<((usize, usize), Subsamp)> {
        let nv12 = format.pixelformat == v4l2::NV12;
        let (width, height, stride) = (
            format.width as usize,
            format.height as usize,
            format.bytesperline as usize,
        );
        if stride < if nv12 { width } else { width * 2 }
            || data.len() < stride * if nv12 { height * 3 / 2 } else { height }
        {
            return None;
        }
        let need = fit((width, height), want);
        let block = (width / need.0)
            .min(height / need.1)
            .min(width / 2)
            .min(height / 2)
            .max(1);
        let size = ((width / block) & !1, (height / block) & !1);
        let half = (size.0 / 2, size.1 / 2);
        self.pixels.resize(size.0 * size.1 + 2 * half.0 * half.1, 0);
        let (luma, chroma) = self.pixels.split_at_mut(size.0 * size.1);
        let (blue, red) = chroma.split_at_mut(half.0 * half.1);
        if nv12 {
            let pairs = &data[stride * height..];
            shrink(
                &Plane {
                    data,
                    stride,
                    first: 0,
                    step: 1,
                },
                (block, block),
                size,
                luma,
            );
            shrink(
                &Plane {
                    data: pairs,
                    stride,
                    first: 0,
                    step: 2,
                },
                (block, block),
                half,
                blue,
            );
            shrink(
                &Plane {
                    data: pairs,
                    stride,
                    first: 1,
                    step: 2,
                },
                (block, block),
                half,
                red,
            );
        } else {
            shrink(
                &Plane {
                    data,
                    stride,
                    first: 0,
                    step: 2,
                },
                (block, block),
                size,
                luma,
            );
            shrink(
                &Plane {
                    data,
                    stride,
                    first: 1,
                    step: 4,
                },
                (block, block * 2),
                half,
                blue,
            );
            shrink(
                &Plane {
                    data,
                    stride,
                    first: 3,
                    step: 4,
                },
                (block, block * 2),
                half,
                red,
            );
        }
        let size = self.trim(size, Subsamp::Sub2x2, need)?;
        if let Some(colours) = Colours::new(
            format.colorspace == v4l2::REC709,
            format.quantization == v4l2::FULL_RANGE,
        ) {
            let (luma, chroma) = self.pixels.split_at_mut(size.0 * size.1);
            let (blue, red) = chroma.split_at_mut(size.0 * size.1 / 4);
            colours.apply(luma, blue, red, size.0);
        }
        Some((size, Subsamp::Sub2x2))
    }

    // Planes with half as many samples again as the picture needs, or more,
    // are brought down to its size before they are compressed, the way the
    // screen would have done it after: compressing them and reading them
    // back then costs no more than what is shown. The size they end with.
    fn trim(
        &mut self,
        size: (usize, usize),
        subsamp: Subsamp,
        need: (usize, usize),
    ) -> Option<(usize, usize)> {
        // Whole chroma samples, so that no plane is padded.
        let (across, down) = subsamp.size();
        let small = (
            need.0.next_multiple_of(across),
            need.1.next_multiple_of(down),
        );
        if small.0 > size.0 || small.1 > size.1 || 2 * size.0 * size.1 < 3 * small.0 * small.1 {
            return Some(size);
        }
        let planes = |(width, height)| YuvImage {
            pixels: (),
            width,
            align: 1,
            height,
            subsamp,
        };
        let (from, to) = (planes(size), planes(small));
        self.smaller.resize(
            turbojpeg::yuv_pixels_len(small.0, 1, small.1, subsamp).ok()?,
            0,
        );
        let (luma, chroma) = self.pixels.split_at(from.y_width() * from.y_height());
        let (less, colour) = self.smaller.split_at_mut(small.0 * small.1);
        let scale = (size, small);
        blend(luma, from.y_width(), size, scale, small, less);
        if subsamp != Subsamp::Gray {
            let (wide, part) = (from.uv_size(), to.uv_size());
            let (blue, red) = chroma.split_at(wide.0 * wide.1);
            let (bluer, redder) = colour.split_at_mut(part.0 * part.1);
            blend(blue, wide.0, wide, scale, part, bluer);
            blend(red, wide.0, wide, scale, part, redder);
        }
        mem::swap(&mut self.pixels, &mut self.smaller);
        self.trimmed = true;
        Some(small)
    }

    // Compress the planes in `pixels`, more coarsely if the result is too
    // large. Nothing when it is too large even then.
    fn encode(&mut self, size: (usize, usize), subsamp: Subsamp) -> Option<usize> {
        let (width, height) = size;
        self.encoder.set_subsamp(subsamp).ok()?;
        self.picture
            .resize(self.encoder.buf_len(width, height).ok()?, 0);
        QUALITIES.into_iter().find_map(|quality| {
            self.encoder.set_quality(quality).ok()?;
            let planes = YuvImage {
                pixels: &self.pixels[..],
                width,
                align: 1,
                height,
                subsamp,
            };
            let length = self
                .encoder
                .compress_yuv_to_slice(planes, &mut self.picture)
                .ok()?;
            (length <= LIMIT).then_some(length)
        })
    }

    /// The colour bars shown instead of video in demo mode.
    pub fn bars(&mut self, want: (u32, u32)) -> Option<&[u8]> {
        const BARS: [[u8; 3]; 8] = [
            [0xdb, 0xdb, 0xdb],
            [0xd0, 0xcf, 0x4f],
            [0x48, 0xc6, 0xd0],
            [0x46, 0xbf, 0x69],
            [0xc5, 0x57, 0xbf],
            [0xde, 0x35, 0x48],
            [0x45, 0x45, 0xba],
            [0x27, 0x27, 0x2a],
        ];
        let (width, height) = fit((1280, 720), want);
        self.pixels.clear();
        for y in 0..height {
            for x in 0..width {
                let bar = x * 8 / width;
                let grey = (bar * 34) as u8;
                self.pixels.extend(if y * 720 < 570 * height {
                    BARS[bar]
                } else {
                    [grey; 3]
                });
            }
        }
        self.encoder.set_subsamp(Subsamp::Sub2x2).ok()?;
        self.encoder.set_quality(QUALITIES[0]).ok()?;
        self.picture
            .resize(self.encoder.buf_len(width, height).ok()?, 0);
        let image = Image {
            pixels: &self.pixels[..],
            width,
            pitch: width * 3,
            height,
            format: PixelFormat::RGB,
        };
        let length = self
            .encoder
            .compress_to_slice(image, &mut self.picture)
            .ok()?;
        Some(&self.picture[..length])
    }
}

// A JPEG stores full-range BT.601 luma and chroma. Cameras deliver studio
// range, and HD ones may use BT.709. Factors are 16-bit fixed point.
struct Colours {
    black: i32,
    luma: i32,
    lift: (i32, i32),
    blue: (i32, i32),
    red: (i32, i32),
}

impl Colours {
    // Nothing when the planes are already as a JPEG stores them.
    fn new(rec709: bool, full: bool) -> Option<Self> {
        if full && !rec709 {
            return None;
        }
        let (kr, kb) = if rec709 {
            (0.2126, 0.0722)
        } else {
            (0.299, 0.114)
        };
        let kg = 1.0 - kr - kb;
        let (to_red, to_blue) = (2.0 * (1.0 - kr), 2.0 * (1.0 - kb));
        let (green_u, green_v) = (-to_blue * kb / kg, -to_red * kr / kg);
        let lift = (
            0.587 * green_u + 0.114 * to_blue,
            0.299 * to_red + 0.587 * green_v,
        );
        let (luma, chroma) = if full {
            (1.0, 1.0)
        } else {
            (255.0 / 219.0, 255.0 / 224.0)
        };
        let fixed = |value: f64| (value * 65536.0).round() as i32;
        Some(Self {
            black: if full { 0 } else { 16 },
            luma: fixed(luma),
            lift: (fixed(lift.0 * chroma), fixed(lift.1 * chroma)),
            blue: (
                fixed((to_blue - lift.0) / 1.772 * chroma),
                fixed(-lift.1 / 1.772 * chroma),
            ),
            red: (
                fixed(-lift.0 / 1.402 * chroma),
                fixed((to_red - lift.1) / 1.402 * chroma),
            ),
        })
    }

    // Planes with one chroma sample for each two by two luma samples.
    fn apply(&self, luma: &mut [u8], blue: &mut [u8], red: &mut [u8], width: usize) {
        let byte = |value: i32| (value >> 16).clamp(0, 255) as u8;
        let pairs = blue
            .chunks_exact_mut(width / 2)
            .zip(red.chunks_exact_mut(width / 2));
        for (rows, (blue, red)) in luma.chunks_exact_mut(width * 2).zip(pairs) {
            let (upper, lower) = rows.split_at_mut(width);
            let quads = upper
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(lower.as_chunks_mut::<2>().0);
            for ((top, bottom), (u, v)) in quads.zip(blue.iter_mut().zip(red.iter_mut())) {
                let (cb, cr) = (i32::from(*u) - 128, i32::from(*v) - 128);
                let lift = self.lift.0 * cb + self.lift.1 * cr + 32768;
                for y in top.iter_mut().chain(bottom) {
                    *y = byte((i32::from(*y) - self.black) * self.luma + lift);
                }
                *u = byte(self.blue.0 * cb + self.blue.1 * cr + (128 << 16) + 32768);
                *v = byte(self.red.0 * cb + self.red.1 * cr + (128 << 16) + 32768);
            }
        }
    }
}

/// A picture as one line for the interface.
pub fn line(picture: &[u8]) -> String {
    let mut line = String::with_capacity(picture.len().div_ceil(3) * 4 + 1);
    line.push('@');
    STANDARD.encode_string(picture, &mut line);
    line
}

fn pack(size: (u32, u32)) -> u64 {
    u64::from(size.0) << 32 | u64::from(size.1)
}

struct Link {
    stop: AtomicBool,
    drawn: AtomicBool,
    size: AtomicU64,
}

/// A running video stream. Dropping it does not stop it: `interrupt`, then `join`.
pub struct Capture {
    link: Arc<Link>,
    thread: JoinHandle<()>,
}

impl Capture {
    /// Stream from the camera on a thread of its own. `picture` receives
    /// each line to send and `ended` the reason the stream stopped by
    /// itself, or nothing after an `interrupt`.
    pub fn start(
        device: Device,
        size: (u32, u32),
        picture: impl Fn(String) + Send + 'static,
        ended: impl FnOnce(String) + Send + 'static,
    ) -> Self {
        let link = Arc::new(Link {
            stop: AtomicBool::new(false),
            drawn: AtomicBool::new(true),
            size: AtomicU64::new(pack(size)),
        });
        let shared = link.clone();
        let thread = thread::spawn(move || {
            let present = || Device::discover(Path::new("/sys/class")).contains(&device);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                stream(Path::new(&device.video), &present, &shared, &picture)
            }));
            let error = match outcome {
                Ok(result) => result.err().unwrap_or_default(),
                Err(_) => tr("Preview unavailable (%1)").replace("%1", "internal error"),
            };
            ended(if shared.stop.load(Ordering::Relaxed) {
                String::new()
            } else {
                error
            });
        });
        Self { link, thread }
    }
    pub fn interrupt(&self) {
        self.link.stop.store(true, Ordering::Relaxed);
    }
    pub fn interrupted(&self) -> bool {
        self.link.stop.load(Ordering::Relaxed)
    }
    /// The interface has drawn the last picture and can take another.
    pub fn drawn(&self) {
        self.link.drawn.store(true, Ordering::Relaxed);
    }
    pub fn resize(&self, size: (u32, u32)) {
        self.link.size.store(pack(size), Ordering::Relaxed);
    }
    pub fn join(self) {
        let _ = self.thread.join();
    }
}

fn failure(error: &io::Error) -> String {
    if error.raw_os_error() == Some(libc::EBUSY) {
        return tr("Camera in use. Close the other preview or adjust controls without video.");
    }
    // SAFETY: strerror returns a valid string for any error number.
    let text =
        unsafe { std::ffi::CStr::from_ptr(libc::strerror(error.raw_os_error().unwrap_or(0))) };
    tr("Preview unavailable (%1)").replace("%1", &text.to_string_lossy())
}
fn failed() -> String {
    failure(&io::Error::last_os_error())
}

struct Mapping {
    start: *mut libc::c_void,
    length: usize,
}

impl Mapping {
    // The reason is read before anything else can replace it, and nothing is
    // made of a mapping which failed: dropping that would unmap what was
    // never mapped and leave its own error behind.
    fn new(fd: RawFd, length: usize, offset: u64) -> io::Result<Self> {
        // SAFETY: a new shared mapping of a buffer the driver just described.
        let start = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                length,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                offset as libc::off_t,
            )
        };
        if start == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { start, length })
    }
    fn bytes(&self, used: usize) -> &[u8] {
        // SAFETY: the mapping is `length` bytes and stays mapped while borrowed.
        unsafe { std::slice::from_raw_parts(self.start.cast(), used.min(self.length)) }
    }
    // The first `used` bytes, copied to where only this program can change
    // them. Nothing borrows the driver's memory for it. The room is made
    // once, for the largest frame the buffer can hold, and then used again.
    // It never exceeds what a frame may be, whatever the driver says of its
    // buffers: more bytes than that are no frame, and none of them is taken.
    fn copy(&self, used: usize, own: &mut Vec<u8>) {
        let used = used.min(self.length);
        own.clear();
        if used > MOST {
            return;
        }
        own.reserve(self.length.min(MOST));
        // SAFETY: the mapping holds at least `used` bytes and `own` has room
        // for as many. One is the driver's memory and the other this
        // program's, so they cannot overlap. Nothing is expected of the
        // bytes themselves, so they may even change while they are copied.
        unsafe {
            std::ptr::copy_nonoverlapping(self.start.cast::<u8>(), own.as_mut_ptr(), used);
            own.set_len(used);
        }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: unmaps exactly what `new` mapped.
        unsafe { libc::munmap(self.start, self.length) };
    }
}

struct Streaming(RawFd);

impl Drop for Streaming {
    fn drop(&mut self) {
        let mut kind = v4l2::CAPTURE as libc::c_int;
        v4l2::ioctl(self.0, v4l2::STREAMOFF, &mut kind);
    }
}

// Preview reads the selected stream format and never touches audio.
fn stream(
    video: &Path,
    present: &dyn Fn() -> bool,
    link: &Link,
    picture: &dyn Fn(String),
) -> Result<(), String> {
    let flags = libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOFOLLOW;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(flags)
        .open(video)
        .map_err(|error| failure(&error))?;
    let fd = file.as_raw_fd();
    if !present() {
        return Err(tr("Camera disconnected"));
    }
    let mut format = v4l2::Format {
        kind: v4l2::CAPTURE,
        ..Default::default()
    };
    if v4l2::ioctl(fd, v4l2::G_FMT, &mut format) < 0 {
        return Err(failed());
    }
    let mut request = v4l2::RequestBuffers {
        count: 4,
        kind: v4l2::CAPTURE,
        memory: v4l2::MMAP,
        ..Default::default()
    };
    if v4l2::ioctl(fd, v4l2::REQBUFS, &mut request) < 0 {
        return Err(failed());
    }
    let mut buffers = Vec::new();
    let mut buffer = v4l2::Buffer {
        kind: v4l2::CAPTURE,
        memory: v4l2::MMAP,
        ..Default::default()
    };
    for index in 0..request.count {
        buffer.index = index;
        if v4l2::ioctl(fd, v4l2::QUERYBUF, &mut buffer) < 0 {
            return Err(failed());
        }
        buffers.push(
            Mapping::new(fd, buffer.length as usize, buffer.offset & 0xffff_ffff)
                .map_err(|error| failure(&error))?,
        );
        if v4l2::ioctl(fd, v4l2::QBUF, &mut buffer) < 0 {
            return Err(failed());
        }
    }
    let mut kind = v4l2::CAPTURE as libc::c_int;
    if v4l2::ioctl(fd, v4l2::STREAMON, &mut kind) < 0 {
        return Err(failed());
    }
    let _streaming = Streaming(fd);
    let mut transcoder =
        Transcoder::new().ok_or_else(|| tr("Preview unavailable (%1)").replace("%1", "JPEG"))?;
    let compressed = format.pix.pixelformat == v4l2::MJPEG;
    let mut own = Vec::new();
    let mut last_frame = Instant::now();
    let mut throttle: Option<Instant> = None;
    while !link.stop.load(Ordering::Relaxed) {
        if last_frame.elapsed() > Duration::from_millis(4500) {
            return Err(tr("No video received. Check the USB connection."));
        }
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd for an open descriptor.
        let ready = unsafe { libc::poll(&mut poll, 1, 100) };
        let interrupted = || io::Error::last_os_error().raw_os_error() == Some(libc::EINTR);
        if ready == 0 || (ready < 0 && interrupted()) {
            continue;
        }
        // The driver's ioctl is not restarted here: an interrupted wait is retried by the loop.
        // SAFETY: DQBUF fills the buffer description it is given.
        if ready < 0 || unsafe { libc::ioctl(fd, v4l2::DQBUF, std::ptr::from_mut(&mut buffer)) } < 0
        {
            let error = io::Error::last_os_error().raw_os_error();
            if error == Some(libc::EAGAIN) || error == Some(libc::EINTR) {
                continue;
            }
            return Err(failed());
        }
        let filled = buffers.get(buffer.index as usize).filter(|mapping| {
            buffer.bytesused as usize <= mapping.length && buffer.flags & v4l2::BUFFER_ERROR == 0
        });
        if let Some(mapping) = filled {
            if !link.drawn.load(Ordering::Relaxed) {
                // The interface is still drawing. The stream itself is healthy.
                last_frame = Instant::now();
            } else if throttle.is_none_or(|last| last.elapsed() >= Duration::from_millis(29)) {
                throttle = Some(Instant::now());
                let data = taken(mapping, buffer.bytesused as usize, compressed, &mut own);
                if deliver(&mut transcoder, &format.pix, data, link, picture) {
                    last_frame = Instant::now();
                }
            }
        }
        if v4l2::ioctl(fd, v4l2::QBUF, &mut buffer) < 0 {
            return Err(failed());
        }
    }
    Ok(())
}

// The frame in a filled buffer, where it is safe to read. A buffer is
// memory shared with the driver, and a compressed frame says how large its
// picture is, which the decoder reads more than once: were the frame to
// change in between, the decoder would write past the room made for the
// picture. Such a frame is first copied into `own`, which the stream keeps
// from frame to frame. An uncompressed frame is measured by the negotiated
// format alone, and its bytes are only ever shades of colour, so it is read
// in place.
fn taken<'a>(
    mapping: &'a Mapping,
    used: usize,
    compressed: bool,
    own: &'a mut Vec<u8>,
) -> &'a [u8] {
    if compressed {
        mapping.copy(used, own);
        own
    } else {
        mapping.bytes(used)
    }
}

// One whole frame for an interface which is ready for a picture. True when
// the frame shows that video is arriving, whether or not a picture went out.
fn deliver(
    transcoder: &mut Transcoder,
    format: &PixFormat,
    data: &[u8],
    link: &Link,
    picture: &dyn Fn(String),
) -> bool {
    let size = link.size.load(Ordering::Relaxed);
    let want = ((size >> 32) as u32, size as u32);
    match transcoder.frame(format, data, want) {
        Ok(jpeg) => {
            link.drawn.store(false, Ordering::Relaxed);
            picture(line(jpeg));
            true
        }
        // The camera is sending video, only with more detail than one picture
        // can carry. Nothing is owed for it, and the next frame may fit.
        Err(Skipped::Oversize) => true,
        Err(Skipped::Unreadable) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::File,
        os::{fd::FromRawFd, unix::fs::FileExt},
    };

    fn decoded(picture: &[u8]) -> Image<Vec<u8>> {
        turbojpeg::decompress(picture, PixelFormat::RGB).unwrap()
    }
    fn pixel(image: &Image<Vec<u8>>, x: usize, y: usize) -> [u8; 3] {
        let at = y * image.pitch + x * 3;
        [image.pixels[at], image.pixels[at + 1], image.pixels[at + 2]]
    }
    fn sample(width: usize, height: usize, colour: [u8; 3], subsamp: Subsamp) -> Vec<u8> {
        let pixels = colour.repeat(width * height);
        let image = Image {
            pixels: &pixels[..],
            width,
            pitch: width * 3,
            height,
            format: PixelFormat::RGB,
        };
        turbojpeg::compress(image, 90, subsamp).unwrap().to_vec()
    }
    // A frame in four colours, one to each quarter, so that a picture of it
    // shows where every part of the frame went.
    const QUARTERS: [[u8; 3]; 4] = [[200, 40, 90], [30, 160, 220], [240, 200, 20], [70, 70, 70]];
    fn quarter(x: usize, y: usize, size: (usize, usize)) -> usize {
        usize::from(y >= size.1 / 2) * 2 + usize::from(x >= size.0 / 2)
    }
    fn quartered(width: usize, height: usize, subsamp: Subsamp) -> Vec<u8> {
        let pixels: Vec<u8> = (0..width * height)
            .flat_map(|at| QUARTERS[quarter(at % width, at / width, (width, height))])
            .collect();
        let image = Image {
            pixels: &pixels[..],
            width,
            pitch: width * 3,
            height,
            format: PixelFormat::RGB,
        };
        turbojpeg::compress(image, 90, subsamp).unwrap().to_vec()
    }
    // The middle of each quarter of a picture.
    fn quarters(image: &Image<Vec<u8>>) -> [[u8; 3]; 4] {
        [(1, 1), (3, 1), (1, 3), (3, 3)]
            .map(|(x, y)| pixel(image, image.width * x / 4, image.height * y / 4))
    }
    // A colour as a JPEG stores it: full-range BT.601.
    fn stored(colour: [u8; 3]) -> [u8; 3] {
        let [r, g, b] = colour.map(f64::from);
        [
            0.299 * r + 0.587 * g + 0.114 * b,
            128.0 - 0.168736 * r - 0.331264 * g + 0.5 * b,
            128.0 + 0.5 * r - 0.418688 * g - 0.081312 * b,
        ]
        .map(|value| value.round() as u8)
    }
    fn close(seen: [u8; 3], expected: [u8; 3]) -> bool {
        seen.iter().zip(expected).all(|(a, b)| a.abs_diff(b) < 6)
    }
    // Memory shared the way a driver's buffer is: what is written to the
    // file shows in the mapping at once.
    fn shared(bytes: &[u8]) -> (File, Mapping) {
        // SAFETY: the name is a terminated string.
        let fd = unsafe { libc::memfd_create(c"venusctl-test".as_ptr(), libc::MFD_CLOEXEC) };
        assert!(fd >= 0);
        // SAFETY: the descriptor is new and owned by nothing else.
        let memory = unsafe { File::from_raw_fd(fd) };
        memory.write_all_at(bytes, 0).unwrap();
        let mapping = Mapping::new(fd, bytes.len(), 0).unwrap();
        (memory, mapping)
    }
    fn format(width: u32, height: u32, pixelformat: u32) -> PixFormat {
        PixFormat {
            width,
            height,
            pixelformat,
            field: 0,
            bytesperline: 0,
            sizeimage: 0,
            colorspace: 0,
            private: 0,
            flags: 0,
            encoding: 0,
            quantization: 0,
            transfer: 0,
        }
    }

    #[test]
    fn synthetic_preview_formats() {
        let mut transcoder = Transcoder::new().unwrap();
        let green = sample(128, 72, [0, 255, 0], Subsamp::Sub2x1);
        let mut fmt = format(128, 72, v4l2::MJPEG);
        let frame = decoded(transcoder.frame(&fmt, &green, (1440, 1080)).unwrap());
        assert_eq!((frame.width, frame.height), (128, 72));
        assert!(pixel(&frame, 0, 0)[1] > 245);
        for code in [v4l2::NV12, v4l2::YUYV] {
            fmt.pixelformat = code;
            fmt.bytesperline = fmt.width * if code == v4l2::NV12 { 1 } else { 2 } + 8;
            let rows =
                vec![128u8; fmt.bytesperline as usize * if code == v4l2::NV12 { 108 } else { 72 }];
            let frame = decoded(transcoder.frame(&fmt, &rows, (1440, 1080)).unwrap());
            assert_eq!((frame.width, frame.height), (128, 72));
            let mid = pixel(&frame, 50, 50);
            assert!((120..=140).contains(&mid[1]), "{mid:?}");
            assert!(mid[1].abs_diff(mid[2]) < 4);
            let short = transcoder.frame(&fmt, &rows[..rows.len() - 1], (1440, 1080));
            assert_eq!(short.err(), Some(Skipped::Unreadable));
        }
        fmt.pixelformat = v4l2::fourcc(b"BGR3");
        let unknown = transcoder.frame(&fmt, &green, (1440, 1080));
        assert_eq!(unknown.err(), Some(Skipped::Unreadable));
    }

    #[test]
    fn frames_are_reduced_while_decoding() {
        let mut transcoder = Transcoder::new().unwrap();
        for (source, want, expected) in [
            ((3840, 2160), (919, 517), (960, 540)),
            ((3840, 2160), (438, 246), (480, 270)),
            ((1920, 1080), (919, 517), (960, 540)),
            ((1920, 1080), (700, 394), (720, 405)),
            ((1920, 1080), (1440, 810), (1440, 810)),
            ((1280, 720), (768, 432), (800, 450)),
            ((1280, 720), (1052, 592), (1280, 720)),
            ((1280, 720), (1440, 1080), (1280, 720)),
            ((640, 480), (768, 432), (640, 480)),
        ] {
            let frame = sample(source.0, source.1, [200, 40, 90], Subsamp::Sub2x1);
            let fmt = format(source.0 as u32, source.1 as u32, v4l2::MJPEG);
            let picture = transcoder.frame(&fmt, &frame, want).unwrap();
            let header = turbojpeg::read_header(picture).unwrap();
            assert_eq!(
                (header.width, header.height),
                expected,
                "{source:?} for {want:?}"
            );
            assert_eq!(header.subsamp, Subsamp::Sub2x1);
            let colour = pixel(&decoded(picture), expected.0 / 2, expected.1 / 2);
            assert!(
                colour[0].abs_diff(200) < 6
                    && colour[1].abs_diff(40) < 6
                    && colour[2].abs_diff(90) < 6,
                "{colour:?}"
            );
        }
    }

    #[test]
    fn damaged_frames_are_shown_or_skipped() {
        let mut transcoder = Transcoder::new().unwrap();
        let frame = sample(640, 360, [10, 120, 230], Subsamp::Sub2x2);
        let fmt = format(640, 360, v4l2::MJPEG);
        // A frame cut short still shows its top, as it always has.
        assert!(
            transcoder
                .frame(&fmt, &frame[..frame.len() * 2 / 3], SIZE)
                .is_ok()
        );
        let mut skipped = |fmt: &PixFormat, data: &[u8]| transcoder.frame(fmt, data, SIZE).err();
        assert_eq!(skipped(&fmt, &frame[..40]), Some(Skipped::Unreadable));
        assert_eq!(skipped(&fmt, b"not a picture"), Some(Skipped::Unreadable));
        assert_eq!(skipped(&fmt, &[]), Some(Skipped::Unreadable));
        for (width, height) in [(0, 360), (641, 360), (8192, 360)] {
            let fmt = format(width, height, v4l2::MJPEG);
            assert_eq!(skipped(&fmt, &frame), Some(Skipped::Unreadable));
        }
        // The transcoder keeps working after a bad frame.
        assert_eq!(skipped(&fmt, &frame), None);
    }

    #[test]
    fn a_frame_which_was_not_decoded_shows_the_one_before() {
        // A scan which names a table that does not exist stops the decoder
        // once it has warned of something else, and the decoder then reports
        // the warning alone: a frame decoded, of which nothing was written.
        let fmt = format(1920, 1080, v4l2::MJPEG);
        for subsamp in [Subsamp::Sub2x1, Subsamp::Sub2x2] {
            let good = quartered(1920, 1080, subsamp);
            let mut damaged = sample(1920, 1080, [255; 3], subsamp);
            let scan = damaged
                .windows(2)
                .position(|marker| marker == [0xff, 0xda])
                .unwrap();
            damaged[scan + 10..scan + 12].copy_from_slice(&[0xff, 0xd7]);
            // Blended down to the size it is shown at, sent as decoded, and
            // blended down again: each time over the frame which came before.
            let mut transcoder = Transcoder::new().unwrap();
            for want in [(560, 315), (640, 360), (560, 315)] {
                let before = transcoder.frame(&fmt, &good, want).unwrap().to_vec();
                match transcoder.frame(&fmt, &damaged, want) {
                    Ok(picture) => assert!(picture == before, "{subsamp:?} at {want:?}"),
                    Err(skipped) => assert_eq!(skipped, Skipped::Unreadable),
                }
            }
        }
    }

    #[test]
    fn a_frame_too_detailed_to_send_still_counts_as_video() {
        // Noise is the most detail a frame can hold. Drawn at full size, no
        // picture of it comes near the limit at either quality.
        let mut seed = 1u32;
        let noise: Vec<u8> = (0..1920 * 1080 * 3 / 2)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        let mut fmt = format(1920, 1080, v4l2::NV12);
        fmt.bytesperline = 1920;
        fmt.quantization = v4l2::FULL_RANGE;
        let mut transcoder = Transcoder::new().unwrap();
        let large = bounded(u32::MAX, u32::MAX);
        let whole = transcoder.frame(&fmt, &noise, large);
        assert_eq!(whole.err(), Some(Skipped::Oversize));

        let link = Link {
            stop: AtomicBool::new(false),
            drawn: AtomicBool::new(true),
            size: AtomicU64::new(pack(large)),
        };
        let sent = std::cell::Cell::new(0);
        let count = |_: String| sent.set(sent.get() + 1);
        let waiting = || !link.drawn.load(Ordering::Relaxed);
        // The camera is plainly sending video, so the stream must not end
        // for want of it. Nothing went out, and the next frame is tried.
        assert!(deliver(&mut transcoder, &fmt, &noise, &link, &count));
        assert!(sent.get() == 0 && !waiting());
        // A frame which cannot be read is no sign of video.
        let short = &noise[..noise.len() - 1];
        assert!(!deliver(&mut transcoder, &fmt, short, &link, &count));
        assert!(sent.get() == 0 && !waiting());
        // One which fits is sent, and the interface's word on it awaited.
        let flat = vec![128u8; noise.len()];
        assert!(deliver(&mut transcoder, &fmt, &flat, &link, &count));
        assert!(sent.get() == 1 && waiting());
    }

    #[test]
    fn a_compressed_frame_is_decoded_from_a_copy_of_its_own() {
        let jpeg = sample(640, 360, [10, 120, 230], Subsamp::Sub2x2);
        let fmt = format(640, 360, v4l2::MJPEG);
        let (memory, mapping) = shared(&jpeg);
        // Where a frame says how large its picture is: height, then width.
        let marker = jpeg.windows(2).position(|pair| pair == [0xff, 0xc0]);
        let size = marker.unwrap() + 5;
        assert_eq!(jpeg[size..size + 4], [0x01, 0x68, 0x02, 0x80]);
        let inflated = [0x10, 0x00, 0x10, 0x00];
        let mut transcoder = Transcoder::new().unwrap();
        let mut own = Vec::new();

        // The driver changes its memory once the frame has been taken: the
        // picture is now claimed to be 4096 by 4096. What was taken is not
        // affected, and is decoded as the picture which arrived.
        let data = taken(&mapping, jpeg.len(), true, &mut own);
        memory.write_all_at(&inflated, size as u64).unwrap();
        assert!(data == jpeg);
        let picture = transcoder.frame(&fmt, data, SIZE).unwrap();
        let header = turbojpeg::read_header(picture).unwrap();
        assert_eq!((header.width, header.height), (640, 360));

        // The next frame is the changed one, and is taken the same way, into
        // the room which was made for the first.
        let room = (own.as_ptr(), own.capacity());
        let data = taken(&mapping, jpeg.len(), true, &mut own);
        assert_eq!(data[size..size + 4], inflated);
        assert!(transcoder.frame(&fmt, data, SIZE).is_ok());
        assert_eq!((own.as_ptr(), own.capacity()), room);

        // An uncompressed frame is read where it lies.
        let data = taken(&mapping, jpeg.len(), false, &mut own);
        assert!(std::ptr::eq(data.as_ptr(), mapping.start.cast()) && data.len() == jpeg.len());

        // A buffer said to hold more than any frame may is not taken at all,
        // and no room is made for it.
        memory.set_len(MOST as u64 + 1).unwrap();
        let large = Mapping::new(memory.as_raw_fd(), MOST + 1, 0).unwrap();
        let data = taken(&large, MOST + 1, true, &mut own);
        assert!(data.is_empty());
        assert_eq!(
            transcoder.frame(&fmt, data, SIZE).err(),
            Some(Skipped::Unreadable)
        );
        assert_eq!(own.capacity(), room.1);
    }

    #[test]
    fn a_buffer_which_cannot_be_mapped_says_why() {
        // There is no descriptor to map. The reason given is that, and not
        // what tidying up after the failure would leave behind.
        let error = Mapping::new(-1, 4096, 0).err().unwrap();
        assert_eq!(error.raw_os_error(), Some(libc::EBADF));
        let reason = |number| failure(&io::Error::from_raw_os_error(number));
        assert_eq!(failure(&error), reason(libc::EBADF));
        assert_ne!(failure(&error), reason(libc::EINVAL));
        assert!(reason(libc::EBUSY).starts_with("Camera in use."));
    }

    #[test]
    fn a_wanted_size_of_nothing_gets_the_smallest_picture() {
        let mut transcoder = Transcoder::new().unwrap();
        for code in [v4l2::NV12, v4l2::YUYV] {
            let nv12 = code == v4l2::NV12;
            let mut fmt = format(128, 72, code);
            fmt.bytesperline = fmt.width * if nv12 { 1 } else { 2 };
            let rows = vec![128u8; fmt.bytesperline as usize * if nv12 { 108 } else { 72 }];
            for want in [(0, 0), (0, 432), (768, 0)] {
                let picture = transcoder.frame(&fmt, &rows, want).unwrap();
                let header = turbojpeg::read_header(picture).unwrap();
                assert_eq!((header.width, header.height), (2, 2), "{want:?}");
            }
        }
        let frame = sample(640, 360, [200, 40, 90], Subsamp::Sub2x1);
        let picture = transcoder.frame(&format(640, 360, v4l2::MJPEG), &frame, (0, 0));
        let header = turbojpeg::read_header(picture.unwrap()).unwrap();
        assert_eq!((header.width, header.height), (2, 1));
        let dot = turbojpeg::read_header(transcoder.bars((0, 0)).unwrap()).unwrap();
        assert_eq!((dot.width, dot.height), (1, 1));
        assert_eq!(fit((1920, 1080), (0, 0)), (1, 1));
        assert_eq!(fit((1920, 1080), (0, 432)), (1, 1));
        assert_eq!(fit((1920, 1080), (768, 0)), (2, 1));
    }

    #[test]
    fn uncompressed_frames_keep_their_colours() {
        let mut transcoder = Transcoder::new().unwrap();
        // Studio-range red in BT.709, the usual HD camera output.
        let (y, u, v) = (63u8, 102u8, 240u8);
        let mut fmt = format(1920, 1080, v4l2::NV12);
        fmt.bytesperline = 1920;
        fmt.colorspace = v4l2::REC709;
        let mut nv12 = vec![y; 1920 * 1080];
        nv12.extend([u, v].repeat(960 * 540));
        let frame = decoded(transcoder.frame(&fmt, &nv12, (919, 517)).unwrap());
        assert_eq!((frame.width, frame.height), (960, 540));
        let colour = pixel(&frame, 480, 270);
        assert!(
            colour[0] > 245 && colour[1] < 12 && colour[2] < 12,
            "{colour:?}"
        );
        // The same red from corner to corner when the planes are first
        // brought down to the size shown.
        let frame = decoded(transcoder.frame(&fmt, &nv12, (1176, 662)).unwrap());
        assert_eq!((frame.width, frame.height), (1176, 662));
        for (x, y) in [(0, 0), (1175, 0), (588, 331), (0, 661), (1175, 661)] {
            let colour = pixel(&frame, x, y);
            assert!(
                colour[0] > 245 && colour[1] < 12 && colour[2] < 12,
                "{colour:?} at {x}, {y}"
            );
        }

        fmt.pixelformat = v4l2::YUYV;
        fmt.bytesperline = 3840;
        let yuyv = [y, u, y, v].repeat(960 * 1080);
        let frame = decoded(transcoder.frame(&fmt, &yuyv, (640, 360)).unwrap());
        assert_eq!((frame.width, frame.height), (640, 360));
        let colour = pixel(&frame, 320, 180);
        assert!(
            colour[0] > 245 && colour[1] < 12 && colour[2] < 12,
            "{colour:?}"
        );

        // Full-range BT.601 grey stays grey at the same level.
        fmt.colorspace = 0;
        fmt.quantization = v4l2::FULL_RANGE;
        let grey = decoded(
            transcoder
                .frame(&fmt, &[200u8, 128, 200, 128].repeat(960 * 1080), (640, 360))
                .unwrap(),
        );
        let colour = pixel(&grey, 100, 100);
        assert!(
            colour.iter().all(|channel| channel.abs_diff(200) < 3),
            "{colour:?}"
        );
    }

    #[test]
    fn planes_shrink_by_whole_blocks() {
        let data: Vec<u8> = (0..64).collect();
        let plane = Plane {
            data: &data,
            stride: 8,
            first: 0,
            step: 1,
        };
        let mut out = [0u8; 16];
        shrink(&plane, (1, 1), (8, 2), &mut out);
        assert_eq!(out[..], data[..16]);
        let odd = Plane {
            first: 1,
            step: 2,
            ..plane
        };
        shrink(&odd, (1, 1), (4, 2), &mut out[..8]);
        assert_eq!(out[..8], [1, 3, 5, 7, 9, 11, 13, 15]);
        shrink(&plane, (2, 2), (4, 2), &mut out[..8]);
        assert_eq!(out[..8], [5, 7, 9, 11, 21, 23, 25, 27]);
        shrink(&plane, (4, 4), (2, 2), &mut out[..4]);
        assert_eq!(out[..4], [18, 22, 50, 54]);
        // Interleaved samples, as chroma is stored.
        shrink(
            &Plane {
                data: &data,
                stride: 8,
                first: 1,
                step: 2,
            },
            (2, 4),
            (2, 2),
            &mut out[..4],
        );
        assert_eq!(out[..4], [18, 22, 50, 54]);
        // Four samples to a row of ten bytes: a row starts where the plane
        // says, not where the samples before it ended.
        let long: Vec<u8> = (0..20).collect();
        let spaced = Plane {
            data: &long,
            stride: 10,
            first: 1,
            step: 2,
        };
        shrink(&spaced, (1, 1), (4, 2), &mut out[..8]);
        assert_eq!(out[..8], [1, 3, 5, 7, 11, 13, 15, 17]);
    }

    #[test]
    fn planes_are_blended_to_any_size() {
        // A plane which is the whole of its picture.
        type Size = (usize, usize);
        let whole = |plane: &[u8], stride: usize, extent: Size, size: Size, out: &mut [u8]| {
            blend(plane, stride, extent, (extent, size), size, out)
        };
        let data: Vec<u8> = (0..64).collect();
        let mut out = [0u8; 64];
        whole(&data, 8, (8, 8), (8, 8), &mut out);
        assert_eq!(out[..], data[..]);
        whole(&data, 8, (8, 8), (4, 4), &mut out[..16]);
        assert_eq!(out[..8], [5, 7, 9, 11, 21, 23, 25, 27]);
        // Only what the plane holds is read, whatever lies beside it.
        whole(&data, 8, (6, 2), (3, 1), &mut out[..3]);
        assert_eq!(out[..3], [5, 7, 9]);
        // Three samples from four lie a sixth, a half and five sixths of the
        // way along.
        whole(&[0, 30, 60, 90], 4, (4, 1), (3, 1), &mut out[..3]);
        assert_eq!(out[..3], [5, 45, 85]);
        whole(&[0, 30, 60, 90], 1, (1, 4), (1, 3), &mut out[..3]);
        assert_eq!(out[..3], [5, 45, 85]);
        // A level plane stays level and a ramp keeps rising from one end of
        // the plane to the other, at every size.
        let ramp: Vec<u8> = (0..48 * 48).map(|at| (at % 48 * 5) as u8).collect();
        for side in 1..=48 {
            let mut out = vec![0u8; side * side];
            whole(&[77; 48 * 48], 48, (48, 48), (side, side), &mut out);
            assert!(out.iter().all(|&value| value == 77), "{side}");
            whole(&ramp, 48, (48, 48), (side, side), &mut out);
            for row in out.chunks_exact(side) {
                assert!(row.is_sorted(), "{side}: {row:?}");
                assert_eq!(row, &out[..side]);
            }
            let share = 48usize.div_ceil(side) as i32 * 5;
            let (first, last) = (i32::from(out[0]), i32::from(out[side - 1]));
            assert!(first <= share && last >= 235 - share, "{side}");
        }
    }

    #[test]
    fn planes_of_odd_size_are_each_reduced_from_their_own() {
        let mut transcoder = Transcoder::new().unwrap();
        for subsamp in [
            Subsamp::Sub2x2,
            Subsamp::Sub2x1,
            Subsamp::Sub1x2,
            Subsamp::Sub4x1,
            Subsamp::Sub1x4,
        ] {
            let from = YuvImage {
                pixels: (),
                width: 37,
                align: 1,
                height: 23,
                subsamp,
            };
            let (wide, tall) = from.y_size();
            let (across, down) = from.uv_size();
            // Luma of one shade and its padding of another, then each colour
            // of its own.
            let mut planes = vec![99u8; wide * tall];
            for row in planes.chunks_exact_mut(wide).take(23) {
                row[..37].fill(10);
            }
            planes.extend(vec![20; across * down]);
            planes.extend(vec![30; across * down]);
            transcoder.pixels = planes;
            let size = transcoder.trim((37, 23), subsamp, (20, 12));
            assert_eq!(size, Some((20, 12)), "{subsamp:?}");
            let (luma, colour) = transcoder.pixels.split_at(20 * 12);
            let (blue, red) = colour.split_at(colour.len() / 2);
            assert!(luma.iter().all(|&value| value == 10), "{subsamp:?}");
            assert!(blue.iter().all(|&value| value == 20), "{subsamp:?}");
            assert!(red.iter().all(|&value| value == 30), "{subsamp:?}");
        }
    }

    #[test]
    fn colour_is_reduced_by_as_much_as_luma() {
        // A picture 161 samples wide has 41 of colour, which reach three
        // samples past it, and so has one 161 samples high. Each colour
        // sample holds six times its place along that side.
        let mut transcoder = Transcoder::new().unwrap();
        for (subsamp, size, need) in [
            (Subsamp::Sub4x1, (161, 8), (124, 6)),
            (Subsamp::Sub1x4, (8, 161), (6, 124)),
        ] {
            let across = subsamp == Subsamp::Sub4x1;
            let (wide, tall) = if across { (41, 8) } else { (8, 41) };
            let ramp: Vec<u8> = (0..wide * tall)
                .map(|at| if across { at % wide } else { at / wide })
                .map(|place| (place * 6) as u8)
                .collect();
            transcoder.pixels = [vec![0; 164 * 8], ramp.clone(), ramp].concat();
            assert_eq!(transcoder.trim(size, subsamp, need), Some(need));
            // Now 31 samples of colour along that side, in rows of 31 or of 6.
            let colour = &transcoder.pixels[need.0 * need.1..];
            assert_eq!(colour.len(), 2 * 31 * 6);
            for (at, &value) in colour.iter().enumerate() {
                let along = if across { at % 31 } else { at / 6 % 31 };
                let place = (along as f64 + 0.5) * 161.0 / 124.0 - 0.5;
                assert!(
                    (f64::from(value) - place * 6.0).abs() < 1.0,
                    "{subsamp:?}: {value} at {along}"
                );
            }
        }
    }

    #[test]
    fn a_picture_is_reduced_to_the_size_it_is_sent_at() {
        // 61 rows are asked for and 62 are sent, colour being halved down the
        // picture: all of its 100 rows go into those 62. Luma holds twice its
        // row.
        let mut transcoder = Transcoder::new().unwrap();
        let luma: Vec<u8> = (0..4 * 100).map(|at| (at / 4 * 2) as u8).collect();
        transcoder.pixels = [luma, vec![128; 2 * 4 * 50]].concat();
        let size = transcoder.trim((4, 100), Subsamp::Sub1x2, (4, 61));
        assert_eq!(size, Some((4, 62)));
        for (at, &value) in transcoder.pixels[..4 * 62].iter().enumerate() {
            let place = ((at / 4) as f64 + 0.5) * 100.0 / 62.0 - 0.5;
            assert!(
                (f64::from(value) - place * 2.0).abs() < 1.0,
                "{value} in row {}",
                at / 4
            );
        }
    }

    #[test]
    fn a_picture_much_larger_than_shown_is_made_that_size() {
        let mut transcoder = Transcoder::new().unwrap();
        // However a camera samples its colours, with planes of odd sizes too:
        // three eighths of 1080 rows is 405.
        for (subsamp, expected) in [
            (Subsamp::Sub2x1, (560, 315)),
            (Subsamp::Sub2x2, (560, 316)),
            (Subsamp::None, (560, 315)),
            (Subsamp::Gray, (560, 315)),
            (Subsamp::Sub1x2, (560, 316)),
            (Subsamp::Sub4x1, (560, 315)),
        ] {
            let frame = quartered(1920, 1080, subsamp);
            let fmt = format(1920, 1080, v4l2::MJPEG);
            let picture = transcoder.frame(&fmt, &frame, (560, 315)).unwrap();
            let header = turbojpeg::read_header(picture).unwrap();
            assert_eq!((header.width, header.height), expected, "{subsamp:?}");
            assert_eq!(header.subsamp, subsamp);
            let seen = quarters(&decoded(picture));
            for (seen, colour) in seen.into_iter().zip(QUARTERS) {
                let grey = [stored(colour)[0]; 3];
                let expected = if subsamp == Subsamp::Gray {
                    grey
                } else {
                    colour
                };
                assert!(
                    close(seen, expected),
                    "{subsamp:?}: {seen:?} for {colour:?}"
                );
            }
        }
        // A picture with less than half as much again is sent as it is.
        let frame = quartered(1920, 1080, Subsamp::Sub2x1);
        let picture = transcoder.frame(&format(1920, 1080, v4l2::MJPEG), &frame, (640, 360));
        let header = turbojpeg::read_header(picture.unwrap()).unwrap();
        assert_eq!((header.width, header.height), (720, 405));

        // Uncompressed frames, whose blocks are whole numbers of samples.
        let [upper, lower] = [[0, 1], [2, 3]].map(|pair| pair.map(|at| stored(QUARTERS[at])));
        for (code, source, want, expected) in [
            (v4l2::NV12, (1920, 1080), (1176, 662), (1176, 662)),
            (v4l2::YUYV, (1920, 1080), (1176, 662), (1176, 662)),
            (v4l2::NV12, (1920, 1080), (1440, 810), (1440, 810)),
            (v4l2::YUYV, (1920, 1080), (768, 432), (768, 432)),
            (v4l2::NV12, (3840, 2160), (1440, 810), (1440, 810)),
            (v4l2::NV12, (1920, 1080), (919, 517), (960, 540)),
            (v4l2::YUYV, (3840, 2160), (1176, 662), (1280, 720)),
        ] {
            let (width, height) = source;
            let mut fmt = format(width as u32, height as u32, code);
            fmt.quantization = v4l2::FULL_RANGE;
            let row = |pair: [[u8; 3]; 2], pick: fn([u8; 3], [u8; 3]) -> Vec<u8>| {
                let half = |colour, other| pick(colour, other).repeat(width / 4);
                [half(pair[0], pair[0]), half(pair[1], pair[1])].concat()
            };
            let data = if code == v4l2::NV12 {
                fmt.bytesperline = width as u32;
                let luma = |pair| row(pair, |colour, _| vec![colour[0], colour[0]]);
                let chroma = |pair| row(pair, |colour, _| vec![colour[1], colour[2]]);
                [
                    luma(upper).repeat(height / 2),
                    luma(lower).repeat(height / 2),
                    chroma(upper).repeat(height / 4),
                    chroma(lower).repeat(height / 4),
                ]
                .concat()
            } else {
                fmt.bytesperline = width as u32 * 2;
                let both = |pair| {
                    row(pair, |colour, _| {
                        vec![colour[0], colour[1], colour[0], colour[2]]
                    })
                };
                [
                    both(upper).repeat(height / 2),
                    both(lower).repeat(height / 2),
                ]
                .concat()
            };
            let picture = decoded(transcoder.frame(&fmt, &data, want).unwrap());
            assert_eq!(
                (picture.width, picture.height),
                expected,
                "{source:?} for {want:?}"
            );
            for (seen, colour) in quarters(&picture).into_iter().zip(QUARTERS) {
                assert!(
                    close(seen, colour),
                    "{source:?} for {want:?}: {seen:?} for {colour:?}"
                );
            }
        }
    }

    #[test]
    fn a_picture_of_odd_size_keeps_its_edges() {
        // Three samples in rows of four, and two rows of three.
        let mut luma = [1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9];
        edged(&mut luma, 4, (3, 2));
        assert_eq!(luma, [1, 2, 3, 3, 4, 5, 6, 6, 4, 5, 6, 6]);
        let mut whole = [1, 2, 3, 4];
        edged(&mut whole, 2, (2, 2));
        assert_eq!(whole, [1, 2, 3, 4]);

        let mut transcoder = Transcoder::new().unwrap();
        let apart = |seen: [u8; 3], colour: [u8; 3]| {
            seen.iter().zip(colour).map(|(a, b)| a.abs_diff(b)).max()
        };
        // A frame 424 samples wide ends in half a block of colour, and the
        // decoder leaves the other half out. At three eighths the picture is
        // 159 wide and its luma plane 160.
        for subsamp in [Subsamp::Sub2x2, Subsamp::Sub2x1, Subsamp::Sub4x1] {
            let frame = sample(424, 240, QUARTERS[0], subsamp);
            let fmt = format(424, 240, v4l2::MJPEG);
            let (size, _) = transcoder.planes(&fmt, &frame, (159, 90)).unwrap();
            assert_eq!(size, (159, 90));
            for row in transcoder.pixels[..160 * 90].as_chunks::<160>().0 {
                assert_eq!(row[159], row[158], "{subsamp:?}");
            }
            let picture = decoded(transcoder.frame(&fmt, &frame, (159, 90)).unwrap());
            assert_eq!((picture.width, picture.height), (159, 90));
            for y in 0..90 {
                let off = apart(pixel(&picture, 158, y), pixel(&picture, 80, y));
                assert!(off < Some(3), "{subsamp:?}: {off:?} at row {y}");
            }
        }
        // 1080 rows end in half a block of colour too. At three eighths the
        // picture has 405 rows and its luma plane 406, where the decoder
        // leaves a row from further up the frame.
        let (light, dark) = ([200u8; 3], [90u8; 3]);
        let rows = [light.repeat(1920 * 1072), dark.repeat(1920 * 8)].concat();
        let image = Image {
            pixels: &rows[..],
            width: 1920,
            pitch: 1920 * 3,
            height: 1080,
            format: PixelFormat::RGB,
        };
        for subsamp in [Subsamp::Sub2x2, Subsamp::Sub1x2] {
            let frame = turbojpeg::compress(image, 90, subsamp).unwrap();
            let fmt = format(1920, 1080, v4l2::MJPEG);
            let (size, _) = transcoder.planes(&fmt, &frame, (640, 360)).unwrap();
            assert_eq!(size, (720, 405));
            let luma = &transcoder.pixels[..720 * 406];
            assert!(
                luma[405 * 720..] == luma[404 * 720..405 * 720],
                "{subsamp:?}"
            );
            let picture = decoded(transcoder.frame(&fmt, &frame, (640, 360)).unwrap());
            assert_eq!((picture.width, picture.height), (720, 405));
            for y in 402..405 {
                for x in [0, 360, 719] {
                    let off = apart(pixel(&picture, x, y), dark);
                    assert!(off < Some(3), "{subsamp:?}: {off:?} at {x}, {y}");
                }
            }
        }
    }

    #[test]
    fn camera_colours_become_jpeg_colours() {
        assert!(Colours::new(false, true).is_none());
        let convert = |rec709, full, sample: [u8; 3]| {
            let (mut y, mut u, mut v) = ([sample[0]; 4], [sample[1]], [sample[2]]);
            Colours::new(rec709, full)
                .unwrap()
                .apply(&mut y, &mut u, &mut v, 2);
            [y[0], u[0], v[0]]
        };
        let near = |sample: [u8; 3], expected: [u8; 3]| {
            sample.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1)
        };
        // Studio black, white and grey reach the full range.
        assert_eq!(convert(false, false, [16, 128, 128]), [0, 128, 128]);
        assert_eq!(convert(false, false, [235, 128, 128]), [255, 128, 128]);
        assert_eq!(convert(false, false, [126, 128, 128]), [128, 128, 128]);
        // Red, as each kind of camera sends it, is the red a JPEG stores.
        assert!(near(convert(false, false, [81, 90, 240]), [76, 85, 255]));
        assert!(near(convert(true, false, [63, 102, 240]), [76, 85, 255]));
        assert!(near(convert(true, true, [54, 99, 255]), [76, 85, 255]));
        // Blue exercises the other chroma plane.
        assert!(near(convert(true, false, [32, 240, 118]), [29, 255, 107]));
    }

    #[test]
    fn demo_bars_fill_the_wanted_box() {
        let mut transcoder = Transcoder::new().unwrap();
        let bars = decoded(transcoder.bars(SIZE).unwrap());
        assert_eq!((bars.width, bars.height), (768, 432));
        let close = |colour: [u8; 3], expected: [u8; 3]| {
            colour.iter().zip(expected).all(|(a, b)| a.abs_diff(b) < 12)
        };
        assert!(close(pixel(&bars, 48, 100), [0xdb, 0xdb, 0xdb]));
        assert!(close(pixel(&bars, 528, 100), [0xde, 0x35, 0x48]));
        assert!(close(pixel(&bars, 720, 100), [0x27, 0x27, 0x2a]));
        assert!(close(pixel(&bars, 48, 400), [0, 0, 0]));
        assert!(close(pixel(&bars, 720, 400), [238, 238, 238]));
        let tall = turbojpeg::read_header(transcoder.bars((400, 1000)).unwrap()).unwrap();
        assert_eq!((tall.width, tall.height), (400, 225));
        let line = line(transcoder.bars((160, 90)).unwrap());
        assert!(line.starts_with("@/9j/") && line.len() < 16384 && !line.contains('\n'));
    }

    #[test]
    fn sizes_stay_within_bounds() {
        assert_eq!(bounded(0, 0), (160, 90));
        assert_eq!(bounded(700, 394), (700, 394));
        assert_eq!(bounded(5000, 5000), (1440, 1080));
        assert_eq!(fit((1920, 1080), (768, 432)), (768, 432));
        assert_eq!(fit((1920, 1080), (4000, 4000)), (1920, 1080));
        assert_eq!(fit((640, 480), (768, 432)), (576, 432));
        assert_eq!(fit((4096, 2), (160, 90)), (160, 1));
    }

    // Times the frame path on recorded frames, named like 3840x2160-1.jpg,
    // 1920x1080.nv12 or 1920x1080.yuyv:
    // VENUS_TEST_FRAMES=/some/dir cargo test --release -- --ignored --nocapture times
    // VENUS_TEST_SIZES=438x246,560x315 names the sizes an interface draws at,
    // and VENUS_TEST_PICTURES a folder to keep each picture in, for timing
    // what an interface then does with it.
    #[test]
    #[ignore = "needs recorded frames"]
    fn times_the_frame_path() {
        let Ok(dir) = std::env::var("VENUS_TEST_FRAMES") else {
            return;
        };
        let sizes =
            std::env::var("VENUS_TEST_SIZES").unwrap_or("350x197,700x394,768x432,1440x810".into());
        let wants: Vec<(u32, u32)> = sizes
            .split(',')
            .map(|size| {
                let (width, height) = size.split_once('x').unwrap();
                (width.parse().unwrap(), height.parse().unwrap())
            })
            .collect();
        let pictures = std::env::var("VENUS_TEST_PICTURES").ok();
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        files.sort();
        let mut transcoder = Transcoder::new().unwrap();
        for file in files {
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            let code = match file.extension().and_then(|extension| extension.to_str()) {
                Some("jpg") => v4l2::MJPEG,
                Some("nv12") => v4l2::NV12,
                Some("yuyv") => v4l2::YUYV,
                _ => continue,
            };
            let (width, height) = name
                .split(['-', '.'])
                .next()
                .unwrap()
                .split_once('x')
                .unwrap();
            let mut fmt = format(width.parse().unwrap(), height.parse().unwrap(), code);
            fmt.bytesperline = fmt.width * if code == v4l2::YUYV { 2 } else { 1 };
            fmt.colorspace = v4l2::REC709;
            let data = std::fs::read(&file).unwrap();
            // What taking the frame out of the driver's memory costs, with
            // four buffers in turn as a stream has them.
            let buffers: Vec<_> = (0..4).map(|_| shared(&data)).collect();
            let (mut own, mut best) = (Vec::new(), Duration::MAX);
            for (_, mapping) in buffers.iter().cycle().take(100) {
                let started = Instant::now();
                mapping.copy(data.len(), &mut own);
                best = best.min(started.elapsed());
            }
            println!("{name}: {} bytes copied in {best:?}", data.len());
            for &want in &wants {
                let mut bytes = 0;
                let mut best = Duration::MAX;
                for _ in 0..5 {
                    let started = Instant::now();
                    for _ in 0..20 {
                        bytes = line(transcoder.frame(&fmt, &data, want).unwrap()).len();
                    }
                    best = best.min(started.elapsed() / 20);
                }
                let picture = transcoder.frame(&fmt, &data, want).unwrap();
                let size = turbojpeg::read_header(picture).unwrap();
                println!(
                    "{name} for {want:?}: {best:?} per frame, {}x{}, {bytes} bytes",
                    size.width, size.height
                );
                if let Some(folder) = &pictures {
                    let kept = format!("{folder}/{:04}x{:04}-{name}.jpg", want.0, want.1);
                    std::fs::write(kept, picture).unwrap();
                }
            }
        }
    }

    // Measures the stream path on a real or virtual camera:
    // VENUS_TEST_VIDEO=/dev/video0 cargo test --release -- --ignored streams
    #[test]
    #[ignore = "needs a V4L2 capture device"]
    fn streams_from_a_capture_device() {
        let Ok(video) = std::env::var("VENUS_TEST_VIDEO") else {
            return;
        };
        let link = Link {
            stop: AtomicBool::new(false),
            drawn: AtomicBool::new(true),
            size: AtomicU64::new(pack(SIZE)),
        };
        let count = std::sync::atomic::AtomicUsize::new(0);
        let started = Instant::now();
        let result = stream(Path::new(&video), &|| true, &link, &|line| {
            assert!(line.starts_with("@/9j/"));
            link.drawn.store(true, Ordering::Relaxed);
            if count.fetch_add(1, Ordering::Relaxed) == 89 {
                link.stop.store(true, Ordering::Relaxed);
            }
        });
        assert_eq!(result, Ok(()));
        println!("90 pictures in {:?}", started.elapsed());
    }
}

//! The kernel's video capture interface, as much of it as the camera needs.
//! Layouts are those of 64-bit Linux and are checked when compiling.

use libc::{c_int, c_ulong, c_void};
use std::mem::size_of;

pub const CAPTURE: u32 = 1;
pub const MMAP: u32 = 1;
pub const DISCRETE: u32 = 1;
pub const REC709: u32 = 3;
pub const FULL_RANGE: u32 = 1;
pub const BUFFER_ERROR: u32 = 0x40;

pub const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}
pub const MJPEG: u32 = fourcc(b"MJPG");
pub const NV12: u32 = fourcc(b"NV12");
pub const YUYV: u32 = fourcc(b"YUYV");

const WRITE: c_ulong = 1;
const READ: c_ulong = 2;
const fn request(direction: c_ulong, number: c_ulong, size: usize) -> c_ulong {
    direction << 30 | (size as c_ulong) << 16 | (b'V' as c_ulong) << 8 | number
}
pub const ENUM_FMT: c_ulong = request(READ | WRITE, 2, size_of::<FmtDesc>());
pub const G_FMT: c_ulong = request(READ | WRITE, 4, size_of::<Format>());
pub const S_FMT: c_ulong = request(READ | WRITE, 5, size_of::<Format>());
pub const REQBUFS: c_ulong = request(READ | WRITE, 8, size_of::<RequestBuffers>());
pub const QUERYBUF: c_ulong = request(READ | WRITE, 9, size_of::<Buffer>());
pub const QBUF: c_ulong = request(READ | WRITE, 15, size_of::<Buffer>());
pub const DQBUF: c_ulong = request(READ | WRITE, 17, size_of::<Buffer>());
pub const STREAMON: c_ulong = request(WRITE, 18, size_of::<c_int>());
pub const STREAMOFF: c_ulong = request(WRITE, 19, size_of::<c_int>());
pub const G_PARM: c_ulong = request(READ | WRITE, 21, size_of::<StreamParm>());
pub const S_PARM: c_ulong = request(READ | WRITE, 22, size_of::<StreamParm>());
pub const ENUM_FRAMESIZES: c_ulong = request(READ | WRITE, 74, size_of::<FrameSize>());
pub const ENUM_FRAMEINTERVALS: c_ulong = request(READ | WRITE, 75, size_of::<FrameInterval>());

macro_rules! layout {
    ($($name:ident = $size:literal),*) => {$(
        const _: () = assert!(size_of::<$name>() == $size);
        impl Default for $name {
            fn default() -> Self {
                // SAFETY: every field is a plain integer, for which all-zero is valid.
                unsafe { std::mem::zeroed() }
            }
        }
    )*};
}
layout!(
    Format = 208,
    StreamParm = 204,
    FmtDesc = 64,
    FrameSize = 44,
    FrameInterval = 52,
    RequestBuffers = 20,
    Buffer = 88
);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixFormat {
    pub width: u32,
    pub height: u32,
    pub pixelformat: u32,
    pub field: u32,
    pub bytesperline: u32,
    pub sizeimage: u32,
    pub colorspace: u32,
    pub private: u32,
    pub flags: u32,
    pub encoding: u32,
    pub quantization: u32,
    pub transfer: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Format {
    pub kind: u32,
    // The kernel's union holds pointers, which sets where it starts.
    pub align: [usize; 0],
    pub pix: PixFormat,
    pub rest: [u8; 152],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fraction {
    pub numerator: u32,
    pub denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct StreamParm {
    pub kind: u32,
    pub capability: u32,
    pub capturemode: u32,
    pub timeperframe: Fraction,
    pub extendedmode: u32,
    pub readbuffers: u32,
    pub rest: [u32; 44],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FmtDesc {
    pub index: u32,
    pub kind: u32,
    pub flags: u32,
    pub description: [u8; 32],
    pub pixelformat: u32,
    pub mbus_code: u32,
    pub reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FrameSize {
    pub index: u32,
    pub pixel_format: u32,
    pub kind: u32,
    pub width: u32,
    pub height: u32,
    pub rest: [u32; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FrameInterval {
    pub index: u32,
    pub pixel_format: u32,
    pub width: u32,
    pub height: u32,
    pub kind: u32,
    pub interval: Fraction,
    pub rest: [u32; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RequestBuffers {
    pub count: u32,
    pub kind: u32,
    pub memory: u32,
    pub capabilities: u32,
    pub reserved: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Buffer {
    pub index: u32,
    pub kind: u32,
    pub bytesused: u32,
    pub flags: u32,
    pub field: u32,
    pub timestamp: libc::timeval,
    pub timecode: [u32; 4],
    pub sequence: u32,
    pub memory: u32,
    // The mapping offset fills the low half of the kernel's union.
    pub offset: u64,
    pub length: u32,
    pub reserved: [u32; 2],
}

/// A V4L2 request on an open device, or a stand-in for one in tests.
pub type Ioctl<'a> = &'a mut dyn FnMut(c_ulong, *mut c_void) -> c_int;

/// Make one request, again whenever a signal interrupts it.
pub fn ioctl<T>(fd: c_int, number: c_ulong, argument: &mut T) -> c_int {
    loop {
        // SAFETY: each request number above is paired with the type it was sized from.
        let result = unsafe { libc::ioctl(fd, number, std::ptr::from_mut(argument)) };
        if result != -1 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return result;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn requests_match_the_kernel_headers() {
        assert_eq!(
            [ENUM_FMT, G_FMT, S_FMT, REQBUFS, QUERYBUF, QBUF, DQBUF],
            [
                0xc040_5602,
                0xc0d0_5604,
                0xc0d0_5605,
                0xc014_5608,
                0xc058_5609,
                0xc058_560f,
                0xc058_5611
            ]
        );
        assert_eq!(
            [
                STREAMON,
                STREAMOFF,
                G_PARM,
                S_PARM,
                ENUM_FRAMESIZES,
                ENUM_FRAMEINTERVALS
            ],
            [
                0x4004_5612,
                0x4004_5613,
                0xc0cc_5615,
                0xc0cc_5616,
                0xc02c_564a,
                0xc034_564b
            ]
        );
        assert_eq!([MJPEG, NV12, YUYV], [0x4750_4a4d, 0x3231_564e, 0x5659_5559]);
    }

    #[test]
    fn fields_sit_where_the_kernel_reads_them() {
        assert_eq!(offset_of!(Format, pix), 8);
        assert_eq!(
            [
                offset_of!(PixFormat, colorspace),
                offset_of!(PixFormat, quantization)
            ],
            [24, 40]
        );
        assert_eq!(
            [
                offset_of!(StreamParm, capability),
                offset_of!(StreamParm, timeperframe)
            ],
            [4, 12]
        );
        assert_eq!(
            [
                offset_of!(FmtDesc, description),
                offset_of!(FmtDesc, pixelformat)
            ],
            [12, 44]
        );
        assert_eq!(
            [offset_of!(FrameSize, kind), offset_of!(FrameSize, width)],
            [8, 12]
        );
        assert_eq!(
            [
                offset_of!(FrameInterval, kind),
                offset_of!(FrameInterval, interval)
            ],
            [16, 20]
        );
        assert_eq!(
            [
                offset_of!(Buffer, bytesused),
                offset_of!(Buffer, flags),
                offset_of!(Buffer, timestamp),
                offset_of!(Buffer, sequence),
                offset_of!(Buffer, memory),
                offset_of!(Buffer, offset),
                offset_of!(Buffer, length)
            ],
            [8, 12, 24, 56, 60, 64, 72]
        );
    }
}

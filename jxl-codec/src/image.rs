//! Pixels and what libjxl needs to know about them.

use half::f16;
use jxl_codec_sys as sys;

use crate::{Color, ColorEncoding, Error, Result};

/// The channels of an image, interleaved in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channels {
    Gray,
    GrayAlpha,
    Rgb,
    Rgba,
}

impl Channels {
    pub fn count(self) -> u32 {
        match self {
            Self::Gray => 1,
            Self::GrayAlpha => 2,
            Self::Rgb => 3,
            Self::Rgba => 4,
        }
    }

    pub fn is_gray(self) -> bool {
        matches!(self, Self::Gray | Self::GrayAlpha)
    }

    pub fn has_alpha(self) -> bool {
        matches!(self, Self::GrayAlpha | Self::Rgba)
    }

    pub(crate) fn new(color_channels: u32, alpha: bool) -> Self {
        match (color_channels, alpha) {
            (1, false) => Self::Gray,
            (1, true) => Self::GrayAlpha,
            (_, false) => Self::Rgb,
            (_, true) => Self::Rgba,
        }
    }
}

/// How one sample is held in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleType {
    U8,
    U16,
    F16,
    F32,
}

impl SampleType {
    /// Bytes per sample.
    pub fn size(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::U16 | Self::F16 => 2,
            Self::F32 => 4,
        }
    }

    /// The bit depth that keeps every value of this type.
    pub fn bit_depth(self) -> BitDepth {
        match self {
            Self::U8 => BitDepth::integer(8),
            Self::U16 => BitDepth::integer(16),
            Self::F16 => BitDepth::F16,
            Self::F32 => BitDepth::F32,
        }
    }

    /// The type that holds samples of `depth` without loss.
    pub(crate) fn holding(depth: BitDepth) -> Self {
        match (depth.exponent_bits, depth.bits) {
            (0, ..=8) => Self::U8,
            (0, ..=16) => Self::U16,
            (1.., ..=16) => Self::F16,
            _ => Self::F32,
        }
    }

    fn data_type(self) -> sys::JxlDataType {
        match self {
            Self::U8 => sys::JXL_TYPE_UINT8,
            Self::U16 => sys::JXL_TYPE_UINT16,
            Self::F16 => sys::JXL_TYPE_FLOAT16,
            Self::F32 => sys::JXL_TYPE_FLOAT,
        }
    }
}

/// The bit depth a file stores samples at: integers have no exponent bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BitDepth {
    pub bits: u32,
    pub exponent_bits: u32,
}

impl BitDepth {
    /// IEEE 754 half precision.
    pub const F16: Self = Self {
        bits: 16,
        exponent_bits: 5,
    };
    /// IEEE 754 single precision.
    pub const F32: Self = Self {
        bits: 32,
        exponent_bits: 8,
    };

    pub const fn integer(bits: u32) -> Self {
        Self {
            bits,
            exponent_bits: 0,
        }
    }
}

/// Samples to encode, interleaved by [`Channels`], rows top to bottom with no
/// padding. Integers use their type's full range (a `u16` sample goes up to
/// 65535) whatever bit depth is stored; floats are nominally 0.0 to 1.0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Samples<'a> {
    U8(&'a [u8]),
    U16(&'a [u16]),
    F16(&'a [f16]),
    F32(&'a [f32]),
}

impl<'a> Samples<'a> {
    pub fn sample_type(&self) -> SampleType {
        match self {
            Self::U8(_) => SampleType::U8,
            Self::U16(_) => SampleType::U16,
            Self::F16(_) => SampleType::F16,
            Self::F32(_) => SampleType::F32,
        }
    }

    /// The number of samples.
    pub fn len(&self) -> usize {
        match self {
            Self::U8(s) => s.len(),
            Self::U16(s) => s.len(),
            Self::F16(s) => s.len(),
            Self::F32(s) => s.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(crate) fn as_bytes(&self) -> &'a [u8] {
        let (data, size): (*const u8, usize) = match self {
            Self::U8(s) => (s.as_ptr(), size_of_val(*s)),
            Self::U16(s) => (s.as_ptr().cast(), size_of_val(*s)),
            Self::F16(s) => (s.as_ptr().cast(), size_of_val(*s)),
            Self::F32(s) => (s.as_ptr().cast(), size_of_val(*s)),
        };
        // SAFETY: every sample type is plain data without padding, and the
        // bytes live as long as the samples.
        unsafe { std::slice::from_raw_parts(data, size) }
    }
}

/// Decoded samples, laid out as [`Samples`] are.
#[derive(Clone, Debug, PartialEq)]
pub enum Pixels {
    U8(Vec<u8>),
    U16(Vec<u16>),
    F16(Vec<f16>),
    F32(Vec<f32>),
}

impl Pixels {
    pub fn sample_type(&self) -> SampleType {
        self.as_samples().sample_type()
    }

    /// The number of samples.
    pub fn len(&self) -> usize {
        self.as_samples().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn as_samples(&self) -> Samples<'_> {
        match self {
            Self::U8(p) => Samples::U8(p),
            Self::U16(p) => Samples::U16(p),
            Self::F16(p) => Samples::F16(p),
            Self::F32(p) => Samples::F32(p),
        }
    }

    pub(crate) fn zeroed(sample_type: SampleType, len: usize) -> Self {
        match sample_type {
            SampleType::U8 => Self::U8(vec![0; len]),
            SampleType::U16 => Self::U16(vec![0; len]),
            SampleType::F16 => Self::F16(vec![f16::ZERO; len]),
            SampleType::F32 => Self::F32(vec![0.0; len]),
        }
    }

    pub(crate) fn as_bytes_mut(&mut self) -> &mut [u8] {
        let (data, size): (*mut u8, usize) = match self {
            Self::U8(p) => (p.as_mut_ptr(), size_of_val(p.as_slice())),
            Self::U16(p) => (p.as_mut_ptr().cast(), size_of_val(p.as_slice())),
            Self::F16(p) => (p.as_mut_ptr().cast(), size_of_val(p.as_slice())),
            Self::F32(p) => (p.as_mut_ptr().cast(), size_of_val(p.as_slice())),
        };
        // SAFETY: as in `Samples::as_bytes`, and any bytes are a valid
        // sample.
        unsafe { std::slice::from_raw_parts_mut(data, size) }
    }
}

/// An image to encode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Image<'a> {
    pub width: u32,
    pub height: u32,
    pub channels: Channels,
    pub samples: Samples<'a>,
    /// The depth the file stores; [`Image::new`] takes the samples' own.
    pub bit_depth: BitDepth,
    /// The colour space of the samples; [`Image::new`] takes sRGB.
    pub color: Color<'a>,
}

impl<'a> Image<'a> {
    /// An sRGB image stored at its samples' full depth.
    pub fn new(width: u32, height: u32, channels: Channels, samples: Samples<'a>) -> Self {
        Self {
            width,
            height,
            channels,
            samples,
            bit_depth: samples.sample_type().bit_depth(),
            color: Color::Encoding(ColorEncoding::srgb(channels.is_gray())),
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let len = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|pixels| pixels.checked_mul(self.channels.count() as usize));
        if self.width == 0 || self.height == 0 || len != Some(self.samples.len()) {
            return Err(Error::InvalidInput(
                "the samples don't match the image's size and channels",
            ));
        }
        if self.bit_depth.bits == 0 {
            return Err(Error::InvalidInput("a bit depth needs at least one bit"));
        }
        Ok(())
    }

    pub(crate) fn pixel_format(&self) -> sys::JxlPixelFormat {
        pixel_format(self.channels, self.samples.sample_type())
    }
}

/// How an animation's frame durations are counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Animation {
    /// A duration of one tick lasts `tps_denominator / tps_numerator`
    /// seconds.
    pub tps_numerator: u32,
    pub tps_denominator: u32,
    /// How many times it plays; 0 is forever.
    pub loops: u32,
}

pub(crate) fn pixel_format(channels: Channels, sample_type: SampleType) -> sys::JxlPixelFormat {
    sys::JxlPixelFormat {
        num_channels: channels.count(),
        data_type: sample_type.data_type(),
        endianness: sys::JXL_NATIVE_ENDIAN,
        align: 0,
    }
}

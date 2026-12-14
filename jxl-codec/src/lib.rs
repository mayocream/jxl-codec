//! JPEG XL encoding and decoding through libjxl.
//!
//! - [`encode`] a still image and [`encode_animation`] an animation, from
//!   8-bit, 16-bit or float samples in any colour space, lossless or at a
//!   distance, optionally progressive and with metadata; [`encode_to`]
//!   streams the file into a writer.
//! - [`decode`] a file's frames, colour space and metadata, or feed a
//!   [`Decoder`] as the bytes arrive and see progressive steps.
//! - [`transcode_jpeg`] recompresses a JPEG losslessly, and
//!   [`reconstruct_jpeg`] gives it back byte for byte.
//!
//! Everything runs on libjxl's thread pool, sized to the machine.

mod color;
mod decode;
mod encode;
mod image;
mod metadata;

use std::{ffi::c_void, ptr::NonNull};

pub use color::{
    Color, ColorEncoding, ColorSpace, Primaries, RenderingIntent, TransferFunction, WhitePoint,
};
pub use decode::{
    ColorProfile, DecodeOptions, DecodedImage, Decoder, Event, Frame, ImageInfo, decode,
    reconstruct_jpeg,
};
pub use encode::{
    AnimationFrame, EncodeOptions, Quality, distance_from_quality, encode, encode_animation,
    encode_to, transcode_jpeg,
};
pub use half::f16;
pub use image::{Animation, BitDepth, Channels, Image, Pixels, SampleType, Samples};
use jxl_codec_sys as sys;
pub use metadata::{Metadata, MetadataKind};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    InvalidInput(&'static str),
    #[error("libjxl couldn't allocate its {0}")]
    Allocation(&'static str),
    #[error("libjxl couldn't encode the image: {0}")]
    Encode(EncodeError),
    /// Also a truncated file: once the input is finished, libjxl reports it
    /// as an error rather than asking for more.
    #[error("not a JPEG XL image, or a corrupt or truncated one")]
    Decode,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// libjxl's `JxlEncoderError`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EncodeError {
    #[error("unspecified error")]
    Generic,
    #[error("out of memory")]
    OutOfMemory,
    #[error("JPEG reconstruction data can't be represented")]
    Jbrd,
    #[error("invalid input")]
    BadInput,
    #[error("unsupported input")]
    NotSupported,
    #[error("API misuse")]
    ApiUsage,
}

/// libjxl's thread pool, sized to the machine.
struct Runner(NonNull<c_void>);

impl Runner {
    fn new() -> Result<Self> {
        let runner = unsafe {
            sys::JxlThreadParallelRunnerCreate(
                std::ptr::null(),
                sys::JxlThreadParallelRunnerDefaultNumWorkerThreads(),
            )
        };
        NonNull::new(runner)
            .map(Self)
            .ok_or(Error::Allocation("thread pool"))
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        unsafe { sys::JxlThreadParallelRunnerDestroy(self.0.as_ptr()) }
    }
}

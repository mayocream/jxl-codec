//! JPEG XL encoding and decoding through libjxl.
//!
//! [`encode`] writes an 8-bit sRGB image, lossless or at a Butteraugli
//! distance. [`decode`] reads a file's first frame as 8-bit pixels, with the
//! ICC profile of the colour space they are in. Both run on libjxl's thread
//! pool.

use std::{
    ffi::{c_int, c_void},
    mem::MaybeUninit,
    ptr::{self, NonNull},
};

use jxl_codec_sys as sys;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    InvalidInput(&'static str),
    #[error("libjxl couldn't allocate its {0}")]
    Allocation(&'static str),
    #[error("libjxl couldn't encode the image: {0}")]
    Encode(EncodeError),
    /// Also a truncated file: the input is closed, so libjxl reports it as
    /// an error rather than asking for more.
    #[error("not a JPEG XL image, or a corrupt or truncated one")]
    Decode,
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

/// The channels of an 8-bit image, interleaved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Gray8,
    GrayAlpha8,
    Rgb8,
    Rgba8,
}

impl Layout {
    pub fn channels(self) -> u32 {
        match self {
            Self::Gray8 => 1,
            Self::GrayAlpha8 => 2,
            Self::Rgb8 => 3,
            Self::Rgba8 => 4,
        }
    }

    fn is_gray(self) -> bool {
        matches!(self, Self::Gray8 | Self::GrayAlpha8)
    }

    fn has_alpha(self) -> bool {
        matches!(self, Self::GrayAlpha8 | Self::Rgba8)
    }
}

/// An 8-bit sRGB image to encode: rows top to bottom, no padding.
#[derive(Clone, Copy, Debug)]
pub struct Image<'a> {
    pub width: u32,
    pub height: u32,
    pub layout: Layout,
    pub pixels: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Quality {
    Lossless,
    /// Butteraugli distance: 0.0 is mathematically lossless, 1.0 visually
    /// lossless, and libjxl accepts up to 25.0.
    Distance(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EncodeOptions {
    /// From 1 (fastest) to 10 (slowest); libjxl's default is 7.
    pub effort: u32,
    pub quality: Quality,
}

/// The distance libjxl maps a JPEG-like quality to: 100 is lossless, 90 is
/// visually lossless.
pub fn distance_from_quality(quality: f32) -> f32 {
    unsafe { sys::JxlEncoderDistanceFromQuality(quality) }
}

/// A decoded image: rows top to bottom, no padding.
#[derive(Clone, Debug)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub layout: Layout,
    pub pixels: Vec<u8>,
    /// The colour space of `pixels`, when libjxl can describe it as ICC.
    pub icc_profile: Option<Vec<u8>>,
}

/// libjxl's thread pool, sized to the machine.
struct Runner(NonNull<c_void>);

impl Runner {
    fn new() -> Result<Self> {
        let runner = unsafe {
            sys::JxlThreadParallelRunnerCreate(
                ptr::null(),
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

struct Encoder(NonNull<sys::JxlEncoder>);

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { sys::JxlEncoderDestroy(self.0.as_ptr()) }
    }
}

struct Decoder(NonNull<sys::JxlDecoder>);

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { sys::JxlDecoderDestroy(self.0.as_ptr()) }
    }
}

/// Encodes `image` as a bare JPEG XL codestream, or inside a container when
/// it is past codestream level 5's size limits.
pub fn encode(image: &Image, options: &EncodeOptions) -> Result<Vec<u8>> {
    let channels = image.layout.channels();
    let size = (image.width as usize)
        .checked_mul(image.height as usize)
        .and_then(|pixels| pixels.checked_mul(channels as usize));
    if image.width == 0 || image.height == 0 || size != Some(image.pixels.len()) {
        return Err(Error::InvalidInput(
            "the pixels don't match the image's size and layout",
        ));
    }
    let lossless = options.quality == Quality::Lossless;

    // Declared first, so the encoder that uses it is dropped before it.
    let runner = Runner::new()?;
    let encoder = NonNull::new(unsafe { sys::JxlEncoderCreate(ptr::null()) })
        .map(Encoder)
        .ok_or(Error::Allocation("encoder"))?;
    let enc = encoder.0.as_ptr();
    let check = |status: sys::JxlEncoderStatus| {
        if status == sys::JXL_ENC_SUCCESS {
            Ok(())
        } else {
            Err(encode_error(enc))
        }
    };

    unsafe {
        check(sys::JxlEncoderSetParallelRunner(
            enc,
            Some(sys::JxlThreadParallelRunner),
            runner.0.as_ptr(),
        ))?;

        let mut info = MaybeUninit::<sys::JxlBasicInfo>::uninit();
        sys::JxlEncoderInitBasicInfo(info.as_mut_ptr());
        let mut info = info.assume_init();
        info.xsize = image.width;
        info.ysize = image.height;
        info.bits_per_sample = 8;
        info.exponent_bits_per_sample = 0;
        info.num_color_channels = if image.layout.is_gray() { 1 } else { 3 };
        if image.layout.has_alpha() {
            info.num_extra_channels = 1;
            info.alpha_bits = 8;
            info.alpha_exponent_bits = 0;
        }
        // Lossless keeps the pixels in sRGB; lossy encodes them as XYB.
        info.uses_original_profile = c_int::from(lossless);
        check(sys::JxlEncoderSetBasicInfo(enc, &info))?;

        let mut color = MaybeUninit::<sys::JxlColorEncoding>::uninit();
        sys::JxlColorEncodingSetToSRGB(color.as_mut_ptr(), c_int::from(image.layout.is_gray()));
        check(sys::JxlEncoderSetColorEncoding(enc, color.as_ptr()))?;

        let settings = sys::JxlEncoderFrameSettingsCreate(enc, ptr::null());
        if settings.is_null() {
            return Err(encode_error(enc));
        }
        check(sys::JxlEncoderFrameSettingsSetOption(
            settings,
            sys::JXL_ENC_FRAME_SETTING_EFFORT,
            i64::from(options.effort),
        ))?;
        match options.quality {
            Quality::Lossless => check(sys::JxlEncoderSetFrameLossless(settings, 1))?,
            Quality::Distance(distance) => {
                check(sys::JxlEncoderSetFrameDistance(settings, distance))?
            }
        }

        let format = pixel_format(channels);
        check(sys::JxlEncoderAddImageFrame(
            settings,
            &format,
            image.pixels.as_ptr().cast(),
            image.pixels.len(),
        ))?;
        sys::JxlEncoderCloseInput(enc);

        let mut out = vec![0u8; 64 * 1024];
        let mut used = 0;
        loop {
            let mut next = out.as_mut_ptr().add(used);
            let mut available = out.len() - used;
            let status = sys::JxlEncoderProcessOutput(enc, &mut next, &mut available);
            used = out.len() - available;
            match status {
                sys::JXL_ENC_SUCCESS => break,
                sys::JXL_ENC_NEED_MORE_OUTPUT => out.resize(out.len() * 2, 0),
                _ => return Err(encode_error(enc)),
            }
        }
        out.truncate(used);
        Ok(out)
    }
}

fn encode_error(enc: *mut sys::JxlEncoder) -> Error {
    Error::Encode(match unsafe { sys::JxlEncoderGetError(enc) } {
        sys::JXL_ENC_ERR_OOM => EncodeError::OutOfMemory,
        sys::JXL_ENC_ERR_JBRD => EncodeError::Jbrd,
        sys::JXL_ENC_ERR_BAD_INPUT => EncodeError::BadInput,
        sys::JXL_ENC_ERR_NOT_SUPPORTED => EncodeError::NotSupported,
        sys::JXL_ENC_ERR_API_USAGE => EncodeError::ApiUsage,
        _ => EncodeError::Generic,
    })
}

fn pixel_format(channels: u32) -> sys::JxlPixelFormat {
    sys::JxlPixelFormat {
        num_channels: channels,
        data_type: sys::JXL_TYPE_UINT8,
        endianness: sys::JXL_NATIVE_ENDIAN,
        align: 0,
    }
}

/// Decodes the first frame of a JPEG XL file, codestream or container, as
/// 8-bit pixels in the image's own colour space.
pub fn decode(data: &[u8]) -> Result<DecodedImage> {
    // Declared first, so the decoder that uses it is dropped before it.
    let runner = Runner::new()?;
    let decoder = NonNull::new(unsafe { sys::JxlDecoderCreate(ptr::null()) })
        .map(Decoder)
        .ok_or(Error::Allocation("decoder"))?;
    let dec = decoder.0.as_ptr();
    let check = |status: sys::JxlDecoderStatus| {
        if status == sys::JXL_DEC_SUCCESS {
            Ok(())
        } else {
            Err(Error::Decode)
        }
    };

    unsafe {
        let events =
            sys::JXL_DEC_BASIC_INFO | sys::JXL_DEC_COLOR_ENCODING | sys::JXL_DEC_FULL_IMAGE;
        check(sys::JxlDecoderSubscribeEvents(dec, events as c_int))?;
        check(sys::JxlDecoderSetParallelRunner(
            dec,
            Some(sys::JxlThreadParallelRunner),
            runner.0.as_ptr(),
        ))?;
        // Lets libjxl turn XYB into a colour space only an ICC profile
        // describes.
        check(sys::JxlDecoderSetCms(dec, *sys::JxlGetDefaultCms()))?;
        check(sys::JxlDecoderSetInput(dec, data.as_ptr(), data.len()))?;
        sys::JxlDecoderCloseInput(dec);

        let mut image: Option<DecodedImage> = None;
        let mut xyb = false;
        loop {
            match sys::JxlDecoderProcessInput(dec) {
                sys::JXL_DEC_BASIC_INFO => {
                    let mut info = MaybeUninit::<sys::JxlBasicInfo>::uninit();
                    check(sys::JxlDecoderGetBasicInfo(dec, info.as_mut_ptr()))?;
                    let info = info.assume_init();
                    let alpha = info.alpha_bits > 0;
                    let layout = match (info.num_color_channels, alpha) {
                        (1, false) => Layout::Gray8,
                        (1, true) => Layout::GrayAlpha8,
                        (_, false) => Layout::Rgb8,
                        (_, true) => Layout::Rgba8,
                    };
                    xyb = info.uses_original_profile == 0;
                    image = Some(DecodedImage {
                        width: info.xsize,
                        height: info.ysize,
                        layout,
                        pixels: Vec::new(),
                        icc_profile: None,
                    });
                }
                sys::JXL_DEC_COLOR_ENCODING => {
                    let image = image.as_mut().ok_or(Error::Decode)?;
                    // libjxl decodes XYB into the original colour space
                    // itself when an encoding describes it; one that only an
                    // ICC profile describes goes through the CMS.
                    if xyb
                        && sys::JxlDecoderGetColorAsEncodedProfile(
                            dec,
                            sys::JXL_COLOR_PROFILE_TARGET_ORIGINAL,
                            ptr::null_mut(),
                        ) != sys::JXL_DEC_SUCCESS
                    {
                        let original = icc_profile(dec, sys::JXL_COLOR_PROFILE_TARGET_ORIGINAL)
                            .ok_or(Error::Decode)?;
                        check(sys::JxlDecoderSetOutputColorProfile(
                            dec,
                            ptr::null(),
                            original.as_ptr(),
                            original.len(),
                        ))?;
                    }
                    image.icc_profile = icc_profile(dec, sys::JXL_COLOR_PROFILE_TARGET_DATA);
                }
                sys::JXL_DEC_NEED_IMAGE_OUT_BUFFER => {
                    let image = image.as_mut().ok_or(Error::Decode)?;
                    let format = pixel_format(image.layout.channels());
                    let mut size = 0;
                    check(sys::JxlDecoderImageOutBufferSize(dec, &format, &mut size))?;
                    image.pixels = vec![0; size];
                    check(sys::JxlDecoderSetImageOutBuffer(
                        dec,
                        &format,
                        image.pixels.as_mut_ptr().cast(),
                        size,
                    ))?;
                }
                // The first frame is all that's read.
                sys::JXL_DEC_FULL_IMAGE => return image.ok_or(Error::Decode),
                _ => return Err(Error::Decode),
            }
        }
    }
}

/// The ICC profile libjxl gives for `target`, if it can describe it as one.
unsafe fn icc_profile(
    dec: *const sys::JxlDecoder,
    target: sys::JxlColorProfileTarget,
) -> Option<Vec<u8>> {
    let mut size = 0;
    if unsafe { sys::JxlDecoderGetICCProfileSize(dec, target, &mut size) } != sys::JXL_DEC_SUCCESS {
        return None;
    }
    let mut icc = vec![0; size];
    let status =
        unsafe { sys::JxlDecoderGetColorAsICCProfile(dec, target, icc.as_mut_ptr(), size) };
    (status == sys::JXL_DEC_SUCCESS).then_some(icc)
}

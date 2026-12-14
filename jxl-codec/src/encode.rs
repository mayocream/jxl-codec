//! Encoding: still images, animations, streamed output and JPEG
//! recompression.

use std::{
    ffi::{CString, c_int, c_void},
    io::{self, Seek, SeekFrom, Write},
    mem::MaybeUninit,
    ptr::{self, NonNull},
};

use jxl_codec_sys as sys;

use crate::{Animation, Color, EncodeError, Error, Image, Metadata, Result, Runner};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Quality {
    Lossless,
    /// Butteraugli distance: 1.0 is visually lossless, and libjxl accepts up
    /// to 25.0.
    Distance(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EncodeOptions<'a> {
    /// From 1 (fastest) to 10 (smallest).
    pub effort: u32,
    pub quality: Quality,
    /// Ordered for progressive decoding, as `cjxl -p` writes.
    pub progressive: bool,
    /// Boxes written before the image.
    pub metadata: &'a [Metadata],
    /// Compresses the metadata boxes with Brotli.
    pub compress_metadata: bool,
}

impl Default for EncodeOptions<'_> {
    /// libjxl's defaults: effort 7 at distance 1.0.
    fn default() -> Self {
        Self {
            effort: 7,
            quality: Quality::Distance(1.0),
            progressive: false,
            metadata: &[],
            compress_metadata: false,
        }
    }
}

/// A frame of an animation. Every frame has the first one's size and
/// channels, and the first one's bit depth and colour space are the
/// animation's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationFrame<'a> {
    pub image: Image<'a>,
    /// In ticks of the [`Animation`].
    pub duration: u32,
    pub name: &'a str,
}

/// The distance libjxl maps a JPEG-like quality to, as `cjxl -q` does: 100
/// is lossless, 90 visually lossless.
pub fn distance_from_quality(quality: f32) -> f32 {
    unsafe { sys::JxlEncoderDistanceFromQuality(quality) }
}

/// Encodes a still image.
pub fn encode(image: &Image, options: &EncodeOptions) -> Result<Vec<u8>> {
    image.validate()?;
    let session = Session::start(options.effort)?;
    session.add_metadata(options)?;
    session.describe(image, options, None)?;
    session.add_frame(image, None)?;
    session.output()
}

/// Encodes an animation.
pub fn encode_animation(
    frames: &[AnimationFrame],
    animation: &Animation,
    options: &EncodeOptions,
) -> Result<Vec<u8>> {
    let first = &frames
        .first()
        .ok_or(Error::InvalidInput("an animation needs a frame"))?
        .image;
    for frame in frames {
        frame.image.validate()?;
        if (frame.image.width, frame.image.height, frame.image.channels)
            != (first.width, first.height, first.channels)
        {
            return Err(Error::InvalidInput(
                "every frame needs the first one's size and channels",
            ));
        }
    }
    let session = Session::start(options.effort)?;
    session.add_metadata(options)?;
    session.describe(first, options, Some(animation))?;
    for frame in frames {
        session.add_frame(&frame.image, Some((frame.duration, frame.name)))?;
    }
    session.output()
}

/// Encodes a still image into `writer` as libjxl produces it, from its
/// current position. libjxl reads the samples a block at a time and writes
/// each section once it is done, seeking back to fill in sizes, so it needn't
/// hold the whole image or file; the writer is left at the end of the file.
pub fn encode_to<W: Write + Seek>(
    image: &Image,
    options: &EncodeOptions,
    writer: &mut W,
) -> Result<()> {
    image.validate()?;
    let start = writer.stream_position()?;
    let mut output = Output {
        writer,
        buffer: Vec::new(),
        start,
        position: 0,
        end: 0,
        error: None,
    };
    let format = image.pixel_format();
    let pixel = image.channels.count() as usize * image.samples.sample_type().size();
    let input = Input {
        bytes: image.samples.as_bytes(),
        format,
        pixel,
        row: image.width as usize * pixel,
    };

    // Declared after what it points to, so it is dropped first.
    let session = Session::start(options.effort)?;
    let enc = session.enc();
    unsafe {
        session.check(sys::JxlEncoderSetOutputProcessor(
            enc,
            sys::JxlEncoderOutputProcessor {
                opaque: (&raw mut output).cast(),
                get_buffer: Some(get_buffer::<W>),
                release_buffer: Some(release_buffer::<W>),
                seek: Some(seek::<W>),
                set_finalized_position: Some(set_finalized_position),
            },
        ))?;
        session.add_metadata(options)?;
        session.describe(image, options, None)?;
        session.check(sys::JxlEncoderAddChunkedFrame(
            session.settings,
            1,
            sys::JxlChunkedFrameInputSource {
                opaque: (&raw const input).cast_mut().cast(),
                get_color_channels_pixel_format: Some(input_format),
                get_color_channel_data_at: Some(input_data),
                get_extra_channel_pixel_format: Some(extra_format),
                get_extra_channel_data_at: Some(extra_data),
                release_buffer: Some(release_input),
            },
        ))?;
        sys::JxlEncoderCloseInput(enc);
        let status = sys::JxlEncoderFlushInput(enc);
        if let Some(error) = output.error.take() {
            return Err(Error::Io(error));
        }
        session.check(status)?;
    }
    output
        .writer
        .seek(SeekFrom::Start(output.start + output.end))?;
    Ok(())
}

/// Recompresses a JPEG losslessly: the file decodes to the JPEG's pixels,
/// and [`reconstruct_jpeg`](crate::reconstruct_jpeg) gives back the JPEG
/// byte for byte. Its Exif, XMP and JUMBF are kept as boxes.
pub fn transcode_jpeg(jpeg: &[u8], effort: u32) -> Result<Vec<u8>> {
    let session = Session::start(effort)?;
    let enc = session.enc();
    unsafe {
        session.check(sys::JxlEncoderUseContainer(enc, 1))?;
        session.check(sys::JxlEncoderStoreJPEGMetadata(enc, 1))?;
        session.check(sys::JxlEncoderAddJPEGFrame(
            session.settings,
            jpeg.as_ptr(),
            jpeg.len(),
        ))?;
    }
    session.output()
}

struct Encoder(NonNull<sys::JxlEncoder>);

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { sys::JxlEncoderDestroy(self.0.as_ptr()) }
    }
}

/// An encoder on libjxl's thread pool, with one set of frame settings.
struct Session {
    // Dropped before the runner it uses.
    encoder: Encoder,
    runner: Runner,
    settings: *mut sys::JxlEncoderFrameSettings,
}

impl Session {
    fn start(effort: u32) -> Result<Self> {
        let runner = Runner::new()?;
        let encoder = NonNull::new(unsafe { sys::JxlEncoderCreate(ptr::null()) })
            .map(Encoder)
            .ok_or(Error::Allocation("encoder"))?;
        let mut session = Self {
            encoder,
            runner,
            settings: ptr::null_mut(),
        };
        let enc = session.enc();
        unsafe {
            session.check(sys::JxlEncoderSetParallelRunner(
                enc,
                Some(sys::JxlThreadParallelRunner),
                session.runner.0.as_ptr(),
            ))?;
            // Converts an ICC colour space to XYB for lossy encoding.
            sys::JxlEncoderSetCms(enc, *sys::JxlGetDefaultCms());
            session.settings = sys::JxlEncoderFrameSettingsCreate(enc, ptr::null());
            if session.settings.is_null() {
                return Err(encode_error(enc));
            }
            session.set(sys::JXL_ENC_FRAME_SETTING_EFFORT, i64::from(effort))?;
        }
        Ok(session)
    }

    fn enc(&self) -> *mut sys::JxlEncoder {
        self.encoder.0.as_ptr()
    }

    fn check(&self, status: sys::JxlEncoderStatus) -> Result<()> {
        if status == sys::JXL_ENC_SUCCESS {
            Ok(())
        } else {
            Err(encode_error(self.enc()))
        }
    }

    fn set(&self, option: sys::JxlEncoderFrameSettingId, value: i64) -> Result<()> {
        self.check(unsafe { sys::JxlEncoderFrameSettingsSetOption(self.settings, option, value) })
    }

    fn add_metadata(&self, options: &EncodeOptions) -> Result<()> {
        if options.metadata.is_empty() {
            return Ok(());
        }
        let enc = self.enc();
        unsafe {
            self.check(sys::JxlEncoderUseBoxes(enc))?;
            for metadata in options.metadata {
                let kind = metadata.kind.box_type();
                let contents = metadata.to_box();
                self.check(sys::JxlEncoderAddBox(
                    enc,
                    kind.as_ptr().cast(),
                    contents.as_ptr(),
                    contents.len(),
                    c_int::from(options.compress_metadata),
                ))?;
            }
            sys::JxlEncoderCloseBoxes(enc);
        }
        Ok(())
    }

    /// The image header and the frame settings, from `image`.
    fn describe(
        &self,
        image: &Image,
        options: &EncodeOptions,
        animation: Option<&Animation>,
    ) -> Result<()> {
        let enc = self.enc();
        let lossless = options.quality == Quality::Lossless;
        unsafe {
            let mut info = MaybeUninit::<sys::JxlBasicInfo>::uninit();
            sys::JxlEncoderInitBasicInfo(info.as_mut_ptr());
            let mut info = info.assume_init();
            info.xsize = image.width;
            info.ysize = image.height;
            info.bits_per_sample = image.bit_depth.bits;
            info.exponent_bits_per_sample = image.bit_depth.exponent_bits;
            info.num_color_channels = if image.channels.is_gray() { 1 } else { 3 };
            if image.channels.has_alpha() {
                info.num_extra_channels = 1;
                info.alpha_bits = image.bit_depth.bits;
                info.alpha_exponent_bits = image.bit_depth.exponent_bits;
            }
            // Lossless keeps the samples in their colour space; lossy
            // encodes them as XYB.
            info.uses_original_profile = c_int::from(lossless);
            if let Some(animation) = animation {
                info.have_animation = 1;
                info.animation.tps_numerator = animation.tps_numerator;
                info.animation.tps_denominator = animation.tps_denominator;
                info.animation.num_loops = animation.loops;
            }
            self.check(sys::JxlEncoderSetBasicInfo(enc, &info))?;
            match image.color {
                Color::Encoding(encoding) => {
                    self.check(sys::JxlEncoderSetColorEncoding(enc, &encoding.to_sys()))?
                }
                Color::Icc(icc) => {
                    self.check(sys::JxlEncoderSetICCProfile(enc, icc.as_ptr(), icc.len()))?
                }
            }
            match options.quality {
                Quality::Lossless => {
                    self.check(sys::JxlEncoderSetFrameLossless(self.settings, 1))?
                }
                Quality::Distance(distance) => {
                    self.check(sys::JxlEncoderSetFrameDistance(self.settings, distance))?
                }
            }
        }
        if options.progressive {
            // `cjxl -p`.
            self.set(sys::JXL_ENC_FRAME_SETTING_PROGRESSIVE_AC, 1)?;
            self.set(sys::JXL_ENC_FRAME_SETTING_PROGRESSIVE_DC, 1)?;
            self.set(sys::JXL_ENC_FRAME_SETTING_GROUP_ORDER, 1)?;
            self.set(sys::JXL_ENC_FRAME_SETTING_RESPONSIVE, 1)?;
            self.set(sys::JXL_ENC_FRAME_SETTING_PATCHES, 0)?;
        }
        Ok(())
    }

    /// Adds a frame; an animation's has a duration and a name.
    fn add_frame(&self, image: &Image, animation: Option<(u32, &str)>) -> Result<()> {
        unsafe {
            if let Some((duration, name)) = animation {
                let mut header = MaybeUninit::<sys::JxlFrameHeader>::uninit();
                sys::JxlEncoderInitFrameHeader(header.as_mut_ptr());
                let mut header = header.assume_init();
                header.duration = duration;
                self.check(sys::JxlEncoderSetFrameHeader(self.settings, &header))?;
                // The name stays set for later frames, so it is always set.
                let name = CString::new(name)
                    .map_err(|_| Error::InvalidInput("a frame name holds a NUL"))?;
                self.check(sys::JxlEncoderSetFrameName(self.settings, name.as_ptr()))?;
            }
            let format = image.pixel_format();
            let bytes = image.samples.as_bytes();
            self.check(sys::JxlEncoderAddImageFrame(
                self.settings,
                &format,
                bytes.as_ptr().cast(),
                bytes.len(),
            ))
        }
    }

    /// Closes the input and collects the file.
    fn output(&self) -> Result<Vec<u8>> {
        let enc = self.enc();
        let mut out = vec![0u8; 64 * 1024];
        let mut used = 0;
        unsafe {
            sys::JxlEncoderCloseInput(enc);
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

/// `encode_to`'s writer, as libjxl's output processor. Positions are from
/// where the file starts in the writer.
struct Output<'w, W> {
    writer: &'w mut W,
    buffer: Vec<u8>,
    start: u64,
    position: u64,
    end: u64,
    /// The first write or seek that failed; libjxl is then asked to stop.
    error: Option<io::Error>,
}

unsafe extern "C" fn get_buffer<W: Write + Seek>(
    opaque: *mut c_void,
    size: *mut usize,
) -> *mut c_void {
    let output = unsafe { &mut *opaque.cast::<Output<W>>() };
    let size = unsafe { &mut *size };
    if output.error.is_some() {
        *size = 0;
        return ptr::null_mut();
    }
    let wanted = (*size).max(64 * 1024);
    if output.buffer.len() < wanted {
        output.buffer.resize(wanted, 0);
    }
    *size = output.buffer.len();
    output.buffer.as_mut_ptr().cast()
}

unsafe extern "C" fn release_buffer<W: Write + Seek>(opaque: *mut c_void, written: usize) {
    let output = unsafe { &mut *opaque.cast::<Output<W>>() };
    if output.error.is_some() {
        return;
    }
    match output.writer.write_all(&output.buffer[..written]) {
        Ok(()) => {
            output.position += written as u64;
            output.end = output.end.max(output.position);
        }
        Err(error) => output.error = Some(error),
    }
}

unsafe extern "C" fn seek<W: Write + Seek>(opaque: *mut c_void, position: u64) {
    let output = unsafe { &mut *opaque.cast::<Output<W>>() };
    if output.error.is_some() {
        return;
    }
    match output.writer.seek(SeekFrom::Start(output.start + position)) {
        Ok(_) => output.position = position,
        Err(error) => output.error = Some(error),
    }
}

/// libjxl never seeks before it; a writer that is not a file has nothing to
/// release.
unsafe extern "C" fn set_finalized_position(_: *mut c_void, _: u64) {}

/// `encode_to`'s samples, as libjxl's chunked input. Alpha is interleaved,
/// so libjxl reads no extra channel.
struct Input<'a> {
    bytes: &'a [u8],
    format: sys::JxlPixelFormat,
    /// Bytes per pixel and per row.
    pixel: usize,
    row: usize,
}

unsafe extern "C" fn input_format(opaque: *mut c_void, format: *mut sys::JxlPixelFormat) {
    let input = unsafe { &*opaque.cast::<Input>() };
    unsafe { *format = input.format };
}

unsafe extern "C" fn input_data(
    opaque: *mut c_void,
    x: usize,
    y: usize,
    _: usize,
    _: usize,
    row_offset: *mut usize,
) -> *const c_void {
    let input = unsafe { &*opaque.cast::<Input>() };
    unsafe { *row_offset = input.row };
    input.bytes[y * input.row + x * input.pixel..]
        .as_ptr()
        .cast()
}

unsafe extern "C" fn extra_format(_: *mut c_void, _: usize, _: *mut sys::JxlPixelFormat) {}

unsafe extern "C" fn extra_data(
    _: *mut c_void,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: *mut usize,
) -> *const c_void {
    ptr::null()
}

/// The samples are borrowed for the whole encode.
unsafe extern "C" fn release_input(_: *mut c_void, _: *const c_void) {}

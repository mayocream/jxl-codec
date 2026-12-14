//! Decoding: a streaming [`Decoder`], and [`decode`] and
//! [`reconstruct_jpeg`] over whole files.

use std::{
    ffi::c_int,
    mem::MaybeUninit,
    ptr::{self, NonNull},
};

use jxl_codec_sys as sys;

use crate::{
    Animation, BitDepth, Channels, Color, ColorEncoding, Error, Metadata, MetadataKind, Pixels,
    Result, Runner, SampleType, image::pixel_format,
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DecodeOptions<'a> {
    /// The samples' type; `None` takes the one that holds the file's bit
    /// depth. Integers use their type's full range.
    pub sample_type: Option<SampleType>,
    /// The colour space to convert to, with libjxl's colour management;
    /// `None` keeps the image's own. It must be gray for a gray image.
    pub color: Option<Color<'a>>,
    /// Decodes only the first frame of an animation; the rest is still read
    /// for its metadata.
    pub first_frame_only: bool,
    /// Has a [`Decoder`] give [`Event::Progress`] at each progressive step.
    pub progressive: bool,
}

/// The image header.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageInfo {
    /// As displayed: libjxl applies the orientation.
    pub width: u32,
    pub height: u32,
    pub channels: Channels,
    /// As the file stores it.
    pub bit_depth: BitDepth,
    pub animation: Option<Animation>,
}

/// The colour space of decoded pixels: its encoding when it has one, and an
/// ICC profile when libjxl can write one.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorProfile {
    pub encoding: Option<ColorEncoding>,
    pub icc: Option<Vec<u8>>,
}

/// A displayed frame, with the animation's frames blended in.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// Interleaved by the image's channels, rows top to bottom.
    pub pixels: Pixels,
    /// In ticks of the [`Animation`]; 0 for a still image.
    pub duration: u32,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedImage {
    pub info: ImageInfo,
    pub color: ColorProfile,
    pub frames: Vec<Frame>,
    pub metadata: Vec<Metadata>,
}

/// What [`Decoder::next`] reached.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Info(ImageInfo),
    /// The colour space of the frames to come.
    Color(ColorProfile),
    /// The frame so far, at full size, while it is decoded progressively.
    Progress(Frame),
    Frame(Frame),
    Metadata(Metadata),
    /// Every byte pushed has been used: push more, or finish.
    NeedMoreInput,
    /// The whole file has been read.
    Done,
}

/// Decodes the first frame of a file (codestream or container), or every
/// frame of an animation.
pub fn decode(data: &[u8], options: &DecodeOptions) -> Result<DecodedImage> {
    let mut decoder = Decoder::new(&DecodeOptions {
        progressive: false,
        ..*options
    })?;
    decoder.push(data)?;
    decoder.finish();
    let mut info = None;
    let mut color = None;
    let mut frames = Vec::new();
    let mut metadata = Vec::new();
    loop {
        match decoder.next()? {
            Event::Info(i) => info = Some(i),
            Event::Color(c) => color = Some(c),
            Event::Frame(frame) => frames.push(frame),
            Event::Metadata(m) => metadata.push(m),
            Event::Progress(_) => {}
            Event::NeedMoreInput => return Err(Error::Decode),
            Event::Done => break,
        }
    }
    match (info, color) {
        (Some(info), Some(color)) if !frames.is_empty() => Ok(DecodedImage {
            info,
            color,
            frames,
            metadata,
        }),
        _ => Err(Error::Decode),
    }
}

/// The JPEG a file was recompressed from, byte for byte, or `None` if it
/// wasn't (see [`transcode_jpeg`](crate::transcode_jpeg)).
pub fn reconstruct_jpeg(data: &[u8]) -> Result<Option<Vec<u8>>> {
    let (decoder, _runner) = create()?;
    let dec = decoder.0.as_ptr();
    let mut jpeg: Vec<u8> = Vec::new();
    unsafe {
        let events = sys::JXL_DEC_JPEG_RECONSTRUCTION | sys::JXL_DEC_FULL_IMAGE;
        check(sys::JxlDecoderSubscribeEvents(dec, events as c_int))?;
        check(sys::JxlDecoderSetInput(dec, data.as_ptr(), data.len()))?;
        sys::JxlDecoderCloseInput(dec);
        loop {
            match sys::JxlDecoderProcessInput(dec) {
                sys::JXL_DEC_JPEG_RECONSTRUCTION => {
                    jpeg = vec![0; data.len() + 64 * 1024];
                    check(sys::JxlDecoderSetJPEGBuffer(
                        dec,
                        jpeg.as_mut_ptr(),
                        jpeg.len(),
                    ))?;
                }
                sys::JXL_DEC_JPEG_NEED_MORE_OUTPUT => {
                    let used = jpeg.len() - sys::JxlDecoderReleaseJPEGBuffer(dec);
                    jpeg.resize(jpeg.len() * 2, 0);
                    check(sys::JxlDecoderSetJPEGBuffer(
                        dec,
                        jpeg.as_mut_ptr().add(used),
                        jpeg.len() - used,
                    ))?;
                }
                sys::JXL_DEC_FULL_IMAGE if !jpeg.is_empty() => {
                    let used = jpeg.len() - sys::JxlDecoderReleaseJPEGBuffer(dec);
                    jpeg.truncate(used);
                    return Ok(Some(jpeg));
                }
                // Without reconstruction data, the decoder asks for pixels.
                sys::JXL_DEC_NEED_IMAGE_OUT_BUFFER
                | sys::JXL_DEC_FULL_IMAGE
                | sys::JXL_DEC_SUCCESS => {
                    return Ok(None);
                }
                _ => return Err(Error::Decode),
            }
        }
    }
}

struct DecoderHandle(NonNull<sys::JxlDecoder>);

impl Drop for DecoderHandle {
    fn drop(&mut self) {
        unsafe { sys::JxlDecoderDestroy(self.0.as_ptr()) }
    }
}

/// A decoder on libjxl's thread pool; the handle is dropped first.
fn create() -> Result<(DecoderHandle, Runner)> {
    let runner = Runner::new()?;
    let decoder = NonNull::new(unsafe { sys::JxlDecoderCreate(ptr::null()) })
        .map(DecoderHandle)
        .ok_or(Error::Allocation("decoder"))?;
    check(unsafe {
        sys::JxlDecoderSetParallelRunner(
            decoder.0.as_ptr(),
            Some(sys::JxlThreadParallelRunner),
            runner.0.as_ptr(),
        )
    })?;
    Ok((decoder, runner))
}

fn check(status: sys::JxlDecoderStatus) -> Result<()> {
    if status == sys::JXL_DEC_SUCCESS {
        Ok(())
    } else {
        Err(Error::Decode)
    }
}

enum OutputColor {
    Encoding(ColorEncoding),
    Icc(Vec<u8>),
}

/// A metadata box being written.
struct PendingBox {
    kind: MetadataKind,
    data: Vec<u8>,
}

/// Decodes a file as its bytes arrive: [`push`](Self::push) what there is,
/// call [`next`](Self::next) until it asks for more, and
/// [`finish`](Self::finish) after the last bytes.
pub struct Decoder {
    // Dropped before the runner it uses and the buffers it writes to.
    decoder: DecoderHandle,
    _runner: Runner,
    input: Vec<u8>,
    input_set: bool,
    closed: bool,
    done: bool,
    sample_type: Option<SampleType>,
    color: Option<OutputColor>,
    first_frame_only: bool,
    xyb: bool,
    format: Option<sys::JxlPixelFormat>,
    pixels: Option<Pixels>,
    duration: u32,
    name: String,
    frames: usize,
    pending: Option<PendingBox>,
}

impl Decoder {
    pub fn new(options: &DecodeOptions) -> Result<Self> {
        let (decoder, runner) = create()?;
        let dec = decoder.0.as_ptr();
        unsafe {
            let mut events = sys::JXL_DEC_BASIC_INFO
                | sys::JXL_DEC_COLOR_ENCODING
                | sys::JXL_DEC_FRAME
                | sys::JXL_DEC_FULL_IMAGE
                | sys::JXL_DEC_BOX
                | sys::JXL_DEC_BOX_COMPLETE;
            if options.progressive {
                events |= sys::JXL_DEC_FRAME_PROGRESSION;
                check(sys::JxlDecoderSetProgressiveDetail(dec, sys::kPasses))?;
            }
            check(sys::JxlDecoderSubscribeEvents(dec, events as c_int))?;
            check(sys::JxlDecoderSetDecompressBoxes(dec, 1))?;
            // Converts to a colour space only an ICC profile describes.
            check(sys::JxlDecoderSetCms(dec, *sys::JxlGetDefaultCms()))?;
        }
        Ok(Self {
            decoder,
            _runner: runner,
            input: Vec::new(),
            input_set: false,
            closed: false,
            done: false,
            sample_type: options.sample_type,
            color: options.color.map(|color| match color {
                Color::Encoding(encoding) => OutputColor::Encoding(encoding),
                Color::Icc(icc) => OutputColor::Icc(icc.to_vec()),
            }),
            first_frame_only: options.first_frame_only,
            xyb: false,
            format: None,
            pixels: None,
            duration: 0,
            name: String::new(),
            frames: 0,
            pending: None,
        })
    }

    fn dec(&self) -> *mut sys::JxlDecoder {
        self.decoder.0.as_ptr()
    }

    /// Adds the next bytes of the file.
    pub fn push(&mut self, data: &[u8]) -> Result<()> {
        if self.closed {
            return Err(Error::InvalidInput("the input is already finished"));
        }
        let dec = self.dec();
        unsafe {
            // libjxl keeps the bytes it hasn't used yet; they must come
            // first again.
            if self.input_set {
                let unused = sys::JxlDecoderReleaseInput(dec);
                self.input.drain(..self.input.len() - unused);
            }
            self.input.extend_from_slice(data);
            check(sys::JxlDecoderSetInput(
                dec,
                self.input.as_ptr(),
                self.input.len(),
            ))?;
        }
        self.input_set = true;
        Ok(())
    }

    /// Says no more bytes will come.
    pub fn finish(&mut self) {
        if !self.closed {
            unsafe { sys::JxlDecoderCloseInput(self.dec()) };
            self.closed = true;
        }
    }

    /// Decodes until the next event.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Event> {
        if self.done {
            return Ok(Event::Done);
        }
        let dec = self.dec();
        loop {
            match unsafe { sys::JxlDecoderProcessInput(dec) } {
                sys::JXL_DEC_BASIC_INFO => return self.info().map(Event::Info),
                sys::JXL_DEC_COLOR_ENCODING => return self.color().map(Event::Color),
                sys::JXL_DEC_FRAME => self.frame_header()?,
                sys::JXL_DEC_NEED_IMAGE_OUT_BUFFER => self.image_buffer()?,
                sys::JXL_DEC_FRAME_PROGRESSION => {
                    if unsafe { sys::JxlDecoderFlushImage(dec) } == sys::JXL_DEC_SUCCESS
                        && let Some(pixels) = &self.pixels
                    {
                        return Ok(Event::Progress(Frame {
                            pixels: pixels.clone(),
                            duration: self.duration,
                            name: self.name.clone(),
                        }));
                    }
                }
                sys::JXL_DEC_FULL_IMAGE => {
                    if let Some(pixels) = self.pixels.take() {
                        self.frames += 1;
                        return Ok(Event::Frame(Frame {
                            pixels,
                            duration: self.duration,
                            name: std::mem::take(&mut self.name),
                        }));
                    }
                }
                sys::JXL_DEC_BOX => self.start_box()?,
                sys::JXL_DEC_BOX_NEED_MORE_OUTPUT => self.grow_box()?,
                sys::JXL_DEC_BOX_COMPLETE => {
                    if let Some(metadata) = self.finish_box() {
                        return Ok(Event::Metadata(metadata));
                    }
                }
                sys::JXL_DEC_NEED_MORE_INPUT if !self.closed => return Ok(Event::NeedMoreInput),
                sys::JXL_DEC_SUCCESS => {
                    self.done = true;
                    return Ok(match self.finish_box() {
                        Some(metadata) => Event::Metadata(metadata),
                        None => Event::Done,
                    });
                }
                // Including more input wanted after `finish`: the file is
                // truncated.
                _ => return Err(Error::Decode),
            }
        }
    }

    fn info(&mut self) -> Result<ImageInfo> {
        let dec = self.dec();
        let info = unsafe {
            let mut info = MaybeUninit::<sys::JxlBasicInfo>::uninit();
            check(sys::JxlDecoderGetBasicInfo(dec, info.as_mut_ptr()))?;
            info.assume_init()
        };
        let channels = Channels::new(info.num_color_channels, info.alpha_bits > 0);
        let bit_depth = BitDepth {
            bits: info.bits_per_sample,
            exponent_bits: info.exponent_bits_per_sample,
        };
        let sample_type = self
            .sample_type
            .unwrap_or_else(|| SampleType::holding(bit_depth));
        self.format = Some(pixel_format(channels, sample_type));
        self.xyb = info.uses_original_profile == 0;
        // The size is before the orientation, which can transpose it.
        let (width, height) = if info.orientation >= sys::JXL_ORIENT_TRANSPOSE {
            (info.ysize, info.xsize)
        } else {
            (info.xsize, info.ysize)
        };
        Ok(ImageInfo {
            width,
            height,
            channels,
            bit_depth,
            animation: (info.have_animation != 0).then_some(Animation {
                tps_numerator: info.animation.tps_numerator,
                tps_denominator: info.animation.tps_denominator,
                loops: info.animation.num_loops,
            }),
        })
    }

    fn color(&mut self) -> Result<ColorProfile> {
        let dec = self.dec();
        unsafe {
            match &self.color {
                Some(OutputColor::Encoding(encoding)) => check(
                    sys::JxlDecoderSetOutputColorProfile(dec, &encoding.to_sys(), ptr::null(), 0),
                )?,
                Some(OutputColor::Icc(icc)) => check(sys::JxlDecoderSetOutputColorProfile(
                    dec,
                    ptr::null(),
                    icc.as_ptr(),
                    icc.len(),
                ))?,
                // libjxl decodes XYB into the original colour space itself
                // when an encoding describes it; one only an ICC profile
                // describes goes through the colour management.
                None if self.xyb
                    && encoding(dec, sys::JXL_COLOR_PROFILE_TARGET_ORIGINAL).is_none() =>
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
                None => {}
            }
            Ok(ColorProfile {
                encoding: encoding(dec, sys::JXL_COLOR_PROFILE_TARGET_DATA),
                icc: icc_profile(dec, sys::JXL_COLOR_PROFILE_TARGET_DATA),
            })
        }
    }

    fn frame_header(&mut self) -> Result<()> {
        let dec = self.dec();
        unsafe {
            let mut header = MaybeUninit::<sys::JxlFrameHeader>::uninit();
            check(sys::JxlDecoderGetFrameHeader(dec, header.as_mut_ptr()))?;
            let header = header.assume_init();
            self.duration = header.duration;
            self.name.clear();
            if header.name_length > 0 {
                let mut name = vec![0u8; header.name_length as usize + 1];
                check(sys::JxlDecoderGetFrameName(
                    dec,
                    name.as_mut_ptr().cast(),
                    name.len(),
                ))?;
                name.pop();
                self.name = String::from_utf8_lossy(&name).into_owned();
            }
        }
        Ok(())
    }

    fn image_buffer(&mut self) -> Result<()> {
        let dec = self.dec();
        if self.first_frame_only && self.frames > 0 {
            return check(unsafe { sys::JxlDecoderSkipCurrentFrame(dec) });
        }
        let format = self.format.ok_or(Error::Decode)?;
        let mut size = 0;
        check(unsafe { sys::JxlDecoderImageOutBufferSize(dec, &format, &mut size) })?;
        let sample_type = sample_type_of(&format);
        let mut pixels = Pixels::zeroed(sample_type, size / sample_type.size());
        let bytes = pixels.as_bytes_mut();
        check(unsafe {
            sys::JxlDecoderSetImageOutBuffer(dec, &format, bytes.as_mut_ptr().cast(), bytes.len())
        })?;
        // The heap buffer stays where it is when the `Vec` moves.
        self.pixels = Some(pixels);
        Ok(())
    }

    fn start_box(&mut self) -> Result<()> {
        let dec = self.dec();
        let mut kind = [0u8; 4];
        check(unsafe { sys::JxlDecoderGetBoxType(dec, kind.as_mut_ptr().cast(), 1) })?;
        let Some(kind) = MetadataKind::from_box_type(kind) else {
            return Ok(());
        };
        let mut size = 0u64;
        unsafe { sys::JxlDecoderGetBoxSizeContents(dec, &mut size) };
        // A compressed box's decompressed size isn't known: it grows.
        let mut data = vec![0u8; size.clamp(64, 1 << 20) as usize];
        check(unsafe { sys::JxlDecoderSetBoxBuffer(dec, data.as_mut_ptr(), data.len()) })?;
        self.pending = Some(PendingBox { kind, data });
        Ok(())
    }

    fn grow_box(&mut self) -> Result<()> {
        let dec = self.dec();
        let pending = self.pending.as_mut().ok_or(Error::Decode)?;
        let used = pending.data.len() - unsafe { sys::JxlDecoderReleaseBoxBuffer(dec) };
        pending.data.resize(pending.data.len() * 2, 0);
        check(unsafe {
            sys::JxlDecoderSetBoxBuffer(
                dec,
                pending.data.as_mut_ptr().add(used),
                pending.data.len() - used,
            )
        })
    }

    fn finish_box(&mut self) -> Option<Metadata> {
        let mut pending = self.pending.take()?;
        let used = pending.data.len() - unsafe { sys::JxlDecoderReleaseBoxBuffer(self.dec()) };
        pending.data.truncate(used);
        Some(Metadata::from_box(pending.kind, pending.data))
    }
}

fn sample_type_of(format: &sys::JxlPixelFormat) -> SampleType {
    match format.data_type {
        sys::JXL_TYPE_UINT8 => SampleType::U8,
        sys::JXL_TYPE_UINT16 => SampleType::U16,
        sys::JXL_TYPE_FLOAT16 => SampleType::F16,
        _ => SampleType::F32,
    }
}

unsafe fn encoding(
    dec: *const sys::JxlDecoder,
    target: sys::JxlColorProfileTarget,
) -> Option<ColorEncoding> {
    let mut encoding = MaybeUninit::<sys::JxlColorEncoding>::uninit();
    let status =
        unsafe { sys::JxlDecoderGetColorAsEncodedProfile(dec, target, encoding.as_mut_ptr()) };
    if status != sys::JXL_DEC_SUCCESS {
        return None;
    }
    let encoding = unsafe { encoding.assume_init() };
    ColorEncoding::from_sys(&encoding)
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

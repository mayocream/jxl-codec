//! Encoding and decoding through libjxl: what the wrapper decides is the
//! pixel format, bit depth, colour space, frame, box and buffer handling.

use std::io::{Cursor, Write};

use jxl_codec::{
    Animation, AnimationFrame, BitDepth, Channels, Color, ColorEncoding, DecodeOptions, Decoder,
    EncodeOptions, Error, Event, Image, Metadata, MetadataKind, Pixels, Quality, SampleType,
    Samples, TransferFunction, decode, encode, encode_animation, encode_to, f16, reconstruct_jpeg,
    transcode_jpeg,
};

const CHANNELS: [Channels; 4] = [
    Channels::Gray,
    Channels::GrayAlpha,
    Channels::Rgb,
    Channels::Rgba,
];

/// Gradients with a little noise and a flat square, in every channel.
fn pixels(width: u32, height: u32, channels: Channels, seed: u32) -> Vec<u8> {
    let mut state = 0x9E37_79B9u32 ^ seed;
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            for c in 0..channels.count() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let flat = (10..30).contains(&x) && (10..30).contains(&y);
                let v = if flat {
                    200
                } else {
                    x * 3 + y * 2 + c * 40 + seed + state % 5
                };
                pixels.push((v % 256) as u8);
            }
        }
    }
    pixels
}

fn lossless() -> EncodeOptions<'static> {
    EncodeOptions {
        quality: Quality::Lossless,
        ..EncodeOptions::default()
    }
}

fn mean_error(a: &[u8], b: &[u8]) -> f64 {
    let sum: u64 = a
        .iter()
        .zip(b)
        .map(|(&a, &b)| u64::from(a.abs_diff(b)))
        .sum();
    sum as f64 / a.len() as f64
}

#[test]
fn lossless_channels() {
    let (width, height) = (67, 45);
    for channels in CHANNELS {
        let samples = pixels(width, height, channels, 0);
        let image = Image::new(width, height, channels, Samples::U8(&samples));
        let decoded = decode(
            &encode(&image, &lossless()).expect("encodes"),
            &DecodeOptions::default(),
        )
        .expect("decodes");
        assert_eq!(
            (
                decoded.info.width,
                decoded.info.height,
                decoded.info.channels
            ),
            (width, height, channels)
        );
        assert_eq!(decoded.info.bit_depth, BitDepth::integer(8));
        assert_eq!(decoded.frames.len(), 1);
        assert!(
            decoded.frames[0].pixels == Pixels::U8(samples),
            "{channels:?} changed"
        );
        assert_eq!(
            decoded.color.encoding,
            Some(ColorEncoding::srgb(channels.is_gray()))
        );
        assert!(decoded.color.icc.is_some());
    }
}

#[test]
fn bit_depths() {
    let (width, height) = (40, 30);
    let bytes = pixels(width, height, Channels::Rgba, 1);
    let wide: Vec<u16> = bytes
        .iter()
        .map(|&v| u16::from(v) * 256 + u16::from(v % 7))
        .collect();
    // 10-bit values at u16's full range, as libjxl scales them.
    let ten: Vec<u16> = bytes
        .iter()
        .map(|&v| {
            let v10 = u32::from(v) * 4;
            ((v10 * 65535 + 511) / 1023) as u16
        })
        .collect();
    let halves: Vec<f16> = bytes
        .iter()
        .map(|&v| f16::from_f32(f32::from(v) / 255.0))
        .collect();
    let floats: Vec<f32> = bytes.iter().map(|&v| f32::from(v) / 255.0 - 0.1).collect();
    let cases = [
        (
            Samples::U16(&wide),
            BitDepth::integer(16),
            Pixels::U16(wide.clone()),
        ),
        (
            Samples::U16(&ten),
            BitDepth::integer(10),
            Pixels::U16(ten.clone()),
        ),
        (
            Samples::F16(&halves),
            BitDepth::F16,
            Pixels::F16(halves.clone()),
        ),
        (
            Samples::F32(&floats),
            BitDepth::F32,
            Pixels::F32(floats.clone()),
        ),
    ];
    for (samples, bit_depth, expected) in cases {
        let image = Image {
            bit_depth,
            ..Image::new(width, height, Channels::Rgba, samples)
        };
        let decoded = decode(
            &encode(&image, &lossless()).expect("encodes"),
            &DecodeOptions::default(),
        )
        .expect("decodes");
        assert_eq!(decoded.info.bit_depth, bit_depth);
        assert!(
            decoded.frames[0].pixels == expected,
            "{bit_depth:?} changed"
        );
    }

    // An 8-bit image read as floats.
    let image = Image::new(width, height, Channels::Rgba, Samples::U8(&bytes));
    let jxl = encode(&image, &lossless()).expect("encodes");
    let options = DecodeOptions {
        sample_type: Some(SampleType::F32),
        ..DecodeOptions::default()
    };
    let Pixels::F32(read) = &decode(&jxl, &options).expect("decodes").frames[0].pixels else {
        panic!("not floats");
    };
    assert!(
        read.iter()
            .zip(&bytes)
            .all(|(&f, &b)| (f * 255.0 - f32::from(b)).abs() < 0.01)
    );
}

#[test]
fn lossy() {
    let (width, height) = (67, 45);
    let options = EncodeOptions::default();
    for channels in CHANNELS {
        let samples = pixels(width, height, channels, 2);
        let image = Image::new(width, height, channels, Samples::U8(&samples));
        let decoded = decode(
            &encode(&image, &options).expect("encodes"),
            &DecodeOptions::default(),
        )
        .expect("decodes");
        assert_eq!(decoded.info.channels, channels);
        let Pixels::U8(read) = &decoded.frames[0].pixels else {
            panic!("not 8-bit");
        };
        let error = mean_error(read, &samples);
        assert!(error < 4.0, "{channels:?}: mean error {error}");
    }

    let floats: Vec<f32> = pixels(width, height, Channels::Rgb, 3)
        .iter()
        .map(|&v| f32::from(v) / 255.0)
        .collect();
    let image = Image::new(width, height, Channels::Rgb, Samples::F32(&floats));
    let decoded = decode(
        &encode(&image, &options).expect("encodes"),
        &DecodeOptions::default(),
    )
    .expect("decodes");
    let Pixels::F32(read) = &decoded.frames[0].pixels else {
        panic!("not floats");
    };
    let error = read
        .iter()
        .zip(&floats)
        .map(|(a, b)| (a - b).abs())
        .sum::<f32>()
        / floats.len() as f32;
    assert!(error < 0.02, "floats: mean error {error}");
}

#[test]
fn color_spaces() {
    let (width, height) = (32, 32);
    let samples = pixels(width, height, Channels::Rgb, 4);

    // A described colour space is kept as it is.
    let image = Image {
        color: Color::Encoding(ColorEncoding::display_p3()),
        ..Image::new(width, height, Channels::Rgb, Samples::U8(&samples))
    };
    let p3 = decode(
        &encode(&image, &lossless()).expect("encodes"),
        &DecodeOptions::default(),
    )
    .expect("decodes");
    assert_eq!(p3.color.encoding, Some(ColorEncoding::display_p3()));
    assert!(p3.frames[0].pixels == Pixels::U8(samples.clone()));

    // So is an ICC profile, lossless or not.
    let icc = p3.color.icc.expect("a profile");
    let image = Image {
        color: Color::Icc(&icc),
        ..Image::new(width, height, Channels::Rgb, Samples::U8(&samples))
    };
    for options in [lossless(), EncodeOptions::default()] {
        let decoded = decode(
            &encode(&image, &options).expect("encodes"),
            &DecodeOptions::default(),
        )
        .expect("decodes");
        assert_eq!(
            decoded.color.icc.as_ref(),
            Some(&icc),
            "{:?}",
            options.quality
        );
    }

    // Conversion on decoding: sRGB mid-gray is about 55 in linear light.
    let gray = vec![128u8; (width * height) as usize];
    let image = Image::new(width, height, Channels::Gray, Samples::U8(&gray));
    let jxl = encode(&image, &EncodeOptions::default()).expect("encodes");
    let options = DecodeOptions {
        color: Some(Color::Encoding(ColorEncoding::linear_srgb(true))),
        ..DecodeOptions::default()
    };
    let linear = decode(&jxl, &options).expect("decodes");
    assert_eq!(
        linear.color.encoding.map(|e| e.transfer_function),
        Some(TransferFunction::Linear)
    );
    let Pixels::U8(read) = &linear.frames[0].pixels else {
        panic!("not 8-bit");
    };
    assert!(read.iter().all(|&v| v.abs_diff(55) <= 2), "{}", read[0]);
}

#[test]
fn animation() {
    let (width, height) = (24, 16);
    let frames: Vec<Vec<u8>> = (0..3)
        .map(|i| pixels(width, height, Channels::Rgba, 10 * i))
        .collect();
    let names = ["first", "", "third"];
    let animation = Animation {
        tps_numerator: 100,
        tps_denominator: 1,
        loops: 0,
    };
    let input: Vec<AnimationFrame> = frames
        .iter()
        .zip(names)
        .enumerate()
        .map(|(i, (samples, name))| AnimationFrame {
            image: Image::new(width, height, Channels::Rgba, Samples::U8(samples)),
            duration: 10 * (i as u32 + 1),
            name,
        })
        .collect();
    let jxl = encode_animation(&input, &animation, &lossless()).expect("encodes");

    let decoded = decode(&jxl, &DecodeOptions::default()).expect("decodes");
    assert_eq!(decoded.info.animation, Some(animation));
    assert_eq!(decoded.frames.len(), 3);
    for (i, frame) in decoded.frames.iter().enumerate() {
        assert!(
            frame.pixels == Pixels::U8(frames[i].clone()),
            "frame {i} changed"
        );
        assert_eq!(frame.duration, 10 * (i as u32 + 1));
        assert_eq!(frame.name, names[i]);
    }

    let options = DecodeOptions {
        first_frame_only: true,
        ..DecodeOptions::default()
    };
    let first = decode(&jxl, &options).expect("decodes");
    assert_eq!(first.frames.len(), 1);
    assert!(first.frames[0].pixels == Pixels::U8(frames[0].clone()));
}

#[test]
fn metadata() {
    let metadata = [
        Metadata {
            kind: MetadataKind::Exif,
            data: b"MM\0*\0\0\0\x08\0\0".to_vec(),
        },
        Metadata {
            kind: MetadataKind::Xmp,
            data: b"<x:xmpmeta xmlns:x='adobe:ns:meta/'/>".to_vec(),
        },
        Metadata {
            kind: MetadataKind::Other(*b"kohr"),
            data: vec![1, 2, 3],
        },
    ];
    let samples = pixels(16, 16, Channels::Rgb, 5);
    let image = Image::new(16, 16, Channels::Rgb, Samples::U8(&samples));
    for compress_metadata in [false, true] {
        let options = EncodeOptions {
            metadata: &metadata,
            compress_metadata,
            ..EncodeOptions::default()
        };
        let decoded = decode(
            &encode(&image, &options).expect("encodes"),
            &DecodeOptions::default(),
        )
        .expect("decodes");
        assert_eq!(
            decoded.metadata, metadata,
            "compressed: {compress_metadata}"
        );
    }
}

#[test]
fn jpeg_recompression() {
    let (width, height) = (64, 48);
    let samples = pixels(width, height, Channels::Rgb, 6);
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 85)
        .encode(
            &samples,
            width as u16,
            height as u16,
            jpeg_encoder::ColorType::Rgb,
        )
        .expect("writes a JPEG");

    let jxl = transcode_jpeg(&jpeg, 7).expect("recompresses");
    assert_eq!(reconstruct_jpeg(&jxl).expect("reads"), Some(jpeg));
    let decoded = decode(&jxl, &DecodeOptions::default()).expect("decodes");
    assert_eq!(
        (decoded.info.width, decoded.info.channels),
        (width, Channels::Rgb)
    );

    let image = Image::new(width, height, Channels::Rgb, Samples::U8(&samples));
    let plain = encode(&image, &EncodeOptions::default()).expect("encodes");
    assert_eq!(reconstruct_jpeg(&plain).expect("reads"), None);
}

#[test]
fn streaming_decoder() {
    let (width, height) = (512, 384);
    let samples = pixels(width, height, Channels::Rgb, 7);
    let image = Image::new(width, height, Channels::Rgb, Samples::U8(&samples));
    let options = EncodeOptions {
        progressive: true,
        ..EncodeOptions::default()
    };
    let jxl = encode(&image, &options).expect("encodes");
    let whole = decode(&jxl, &DecodeOptions::default()).expect("decodes");

    let options = DecodeOptions {
        progressive: true,
        ..DecodeOptions::default()
    };
    let mut decoder = Decoder::new(&options).expect("a decoder");
    let mut chunks = jxl.chunks(2000);
    let mut progress = 0;
    let mut frame = None;
    loop {
        match decoder.next().expect("decodes") {
            Event::NeedMoreInput => match chunks.next() {
                Some(chunk) => decoder.push(chunk).expect("takes input"),
                None => decoder.finish(),
            },
            Event::Progress(_) => progress += 1,
            Event::Frame(f) => frame = Some(f),
            Event::Done => break,
            _ => {}
        }
    }
    assert!(progress > 0, "no progressive step");
    assert_eq!(
        frame.map(|f| f.pixels),
        Some(whole.frames[0].pixels.clone())
    );
}

#[test]
fn streamed_encoding() {
    let (width, height) = (300, 200);
    let samples = pixels(width, height, Channels::Rgba, 8);
    let image = Image::new(width, height, Channels::Rgba, Samples::U8(&samples));
    for options in [lossless(), EncodeOptions::default()] {
        // The file starts where the writer is.
        let mut file = Cursor::new(Vec::new());
        file.write_all(b"pre").expect("writes");
        encode_to(&image, &options, &mut file).expect("encodes");
        assert_eq!(file.position(), file.get_ref().len() as u64);
        let decoded = decode(&file.get_ref()[3..], &DecodeOptions::default()).expect("decodes");
        let Pixels::U8(read) = &decoded.frames[0].pixels else {
            panic!("not 8-bit");
        };
        match options.quality {
            Quality::Lossless => assert!(*read == samples),
            Quality::Distance(_) => assert!(mean_error(read, &samples) < 4.0),
        }
    }
}

#[test]
fn rejects_bad_input() {
    let image = Image::new(4, 4, Channels::Rgb, Samples::U8(&[0; 47]));
    assert!(matches!(
        encode(&image, &lossless()),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        encode_animation(
            &[],
            &Animation {
                tps_numerator: 1,
                tps_denominator: 1,
                loops: 0
            },
            &lossless()
        ),
        Err(Error::InvalidInput(_))
    ));
    assert!(decode(b"not a JPEG XL file", &DecodeOptions::default()).is_err());

    let samples = pixels(16, 16, Channels::Rgb, 9);
    let image = Image::new(16, 16, Channels::Rgb, Samples::U8(&samples));
    let jxl = encode(&image, &lossless()).expect("encodes");
    assert!(matches!(
        decode(&jxl[..jxl.len() / 2], &DecodeOptions::default()),
        Err(Error::Decode)
    ));
}

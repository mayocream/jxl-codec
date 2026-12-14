//! Encoding and decoding through libjxl, for each layout: what the wrapper
//! decides is the pixel format, the colour space and the channel order.

use jxl_codec::{EncodeOptions, Error, Image, Layout, Quality, decode, encode};

const LAYOUTS: [Layout; 4] = [
    Layout::Gray8,
    Layout::GrayAlpha8,
    Layout::Rgb8,
    Layout::Rgba8,
];

/// Gradients with a little noise and a flat square, in every channel.
fn pixels(width: u32, height: u32, layout: Layout) -> Vec<u8> {
    let channels = layout.channels();
    let mut state = 0x9E37_79B9u32;
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            for c in 0..channels {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let flat = (10..30).contains(&x) && (10..30).contains(&y);
                let v = if flat {
                    200
                } else {
                    x * 3 + y * 2 + c * 40 + state % 5
                };
                pixels.push((v % 256) as u8);
            }
        }
    }
    pixels
}

#[test]
fn lossless_round_trip() {
    let (width, height) = (67, 45);
    for layout in LAYOUTS {
        let pixels = pixels(width, height, layout);
        let image = Image {
            width,
            height,
            layout,
            pixels: &pixels,
        };
        let options = EncodeOptions {
            effort: 7,
            quality: Quality::Lossless,
        };
        let jxl = encode(&image, &options).expect("encodes");
        let decoded = decode(&jxl).expect("decodes");
        assert_eq!(
            (decoded.width, decoded.height, decoded.layout),
            (width, height, layout)
        );
        assert!(decoded.pixels == pixels, "{layout:?} changed");
        assert!(decoded.icc_profile.is_some(), "{layout:?} has no profile");
    }
}

#[test]
fn lossy_round_trip() {
    let (width, height) = (67, 45);
    for layout in LAYOUTS {
        let pixels = pixels(width, height, layout);
        let image = Image {
            width,
            height,
            layout,
            pixels: &pixels,
        };
        let options = EncodeOptions {
            effort: 7,
            quality: Quality::Distance(1.0),
        };
        let jxl = encode(&image, &options).expect("encodes");
        let decoded = decode(&jxl).expect("decodes");
        assert_eq!(
            (decoded.width, decoded.height, decoded.layout),
            (width, height, layout)
        );
        let error: u64 = decoded
            .pixels
            .iter()
            .zip(&pixels)
            .map(|(&a, &b)| u64::from(a.abs_diff(b)))
            .sum();
        let mean = error as f64 / pixels.len() as f64;
        assert!(mean < 4.0, "{layout:?}: mean error {mean}");
    }
}

#[test]
fn rejects_bad_input() {
    let image = Image {
        width: 4,
        height: 4,
        layout: Layout::Rgb8,
        pixels: &[0; 47],
    };
    let options = EncodeOptions {
        effort: 7,
        quality: Quality::Lossless,
    };
    assert!(matches!(
        encode(&image, &options),
        Err(Error::InvalidInput(_))
    ));
    assert!(decode(b"not a JPEG XL file").is_err());

    let pixels = pixels(16, 16, Layout::Rgb8);
    let image = Image {
        width: 16,
        height: 16,
        layout: Layout::Rgb8,
        pixels: &pixels,
    };
    let jxl = encode(&image, &options).expect("encodes");
    assert!(matches!(decode(&jxl[..jxl.len() / 2]), Err(Error::Decode)));
}

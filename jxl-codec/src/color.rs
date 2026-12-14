//! Colour spaces: libjxl's `JxlColorEncoding`, or an ICC profile.

use jxl_codec_sys as sys;

/// The colour space of an image's samples.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Color<'a> {
    Encoding(ColorEncoding),
    /// An RGB or gray ICC profile.
    Icc(&'a [u8]),
}

/// A colour space JPEG XL describes without an ICC profile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorEncoding {
    pub color_space: ColorSpace,
    pub white_point: WhitePoint,
    /// Ignored for gray, and read back as sRGB's.
    pub primaries: Primaries,
    pub transfer_function: TransferFunction,
    pub rendering_intent: RenderingIntent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpace {
    Rgb,
    Gray,
    Xyb,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WhitePoint {
    D65,
    /// CIE equal energy.
    E,
    Dci,
    Custom {
        x: f64,
        y: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Primaries {
    Srgb,
    /// ITU-R BT.2100 (BT.2020).
    Bt2100,
    /// DCI-P3, as Display P3 uses with D65.
    P3,
    Custom {
        red: [f64; 2],
        green: [f64; 2],
        blue: [f64; 2],
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TransferFunction {
    Bt709,
    Unknown,
    Linear,
    Srgb,
    /// SMPTE ST 2084.
    Pq,
    Dci,
    /// ARIB STD-B67.
    Hlg,
    /// libjxl's `gamma` field: the encoding exponent, such as 1/2.2.
    Gamma(f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderingIntent {
    Perceptual,
    Relative,
    Saturation,
    Absolute,
}

impl ColorEncoding {
    /// sRGB, as `JxlColorEncodingSetToSRGB` sets it.
    pub fn srgb(gray: bool) -> Self {
        Self {
            color_space: if gray {
                ColorSpace::Gray
            } else {
                ColorSpace::Rgb
            },
            white_point: WhitePoint::D65,
            primaries: Primaries::Srgb,
            transfer_function: TransferFunction::Srgb,
            rendering_intent: RenderingIntent::Relative,
        }
    }

    /// sRGB with a linear transfer function.
    pub fn linear_srgb(gray: bool) -> Self {
        Self {
            transfer_function: TransferFunction::Linear,
            ..Self::srgb(gray)
        }
    }

    /// Display P3: P3 primaries, D65, the sRGB transfer function.
    pub fn display_p3() -> Self {
        Self {
            primaries: Primaries::P3,
            ..Self::srgb(false)
        }
    }

    /// Rec. 2100 with the PQ transfer function.
    pub fn rec2100_pq() -> Self {
        Self {
            primaries: Primaries::Bt2100,
            transfer_function: TransferFunction::Pq,
            ..Self::srgb(false)
        }
    }

    /// Rec. 2100 with the HLG transfer function.
    pub fn rec2100_hlg() -> Self {
        Self {
            primaries: Primaries::Bt2100,
            transfer_function: TransferFunction::Hlg,
            ..Self::srgb(false)
        }
    }

    pub(crate) fn to_sys(self) -> sys::JxlColorEncoding {
        let mut out = sys::JxlColorEncoding {
            color_space: match self.color_space {
                ColorSpace::Rgb => sys::JXL_COLOR_SPACE_RGB,
                ColorSpace::Gray => sys::JXL_COLOR_SPACE_GRAY,
                ColorSpace::Xyb => sys::JXL_COLOR_SPACE_XYB,
                ColorSpace::Unknown => sys::JXL_COLOR_SPACE_UNKNOWN,
            },
            white_point: sys::JXL_WHITE_POINT_D65,
            white_point_xy: [0.0; 2],
            primaries: sys::JXL_PRIMARIES_SRGB,
            primaries_red_xy: [0.0; 2],
            primaries_green_xy: [0.0; 2],
            primaries_blue_xy: [0.0; 2],
            transfer_function: sys::JXL_TRANSFER_FUNCTION_SRGB,
            gamma: 0.0,
            rendering_intent: match self.rendering_intent {
                RenderingIntent::Perceptual => sys::JXL_RENDERING_INTENT_PERCEPTUAL,
                RenderingIntent::Relative => sys::JXL_RENDERING_INTENT_RELATIVE,
                RenderingIntent::Saturation => sys::JXL_RENDERING_INTENT_SATURATION,
                RenderingIntent::Absolute => sys::JXL_RENDERING_INTENT_ABSOLUTE,
            },
        };
        out.white_point = match self.white_point {
            WhitePoint::D65 => sys::JXL_WHITE_POINT_D65,
            WhitePoint::E => sys::JXL_WHITE_POINT_E,
            WhitePoint::Dci => sys::JXL_WHITE_POINT_DCI,
            WhitePoint::Custom { x, y } => {
                out.white_point_xy = [x, y];
                sys::JXL_WHITE_POINT_CUSTOM
            }
        };
        out.primaries = match self.primaries {
            Primaries::Srgb => sys::JXL_PRIMARIES_SRGB,
            Primaries::Bt2100 => sys::JXL_PRIMARIES_2100,
            Primaries::P3 => sys::JXL_PRIMARIES_P3,
            Primaries::Custom { red, green, blue } => {
                out.primaries_red_xy = red;
                out.primaries_green_xy = green;
                out.primaries_blue_xy = blue;
                sys::JXL_PRIMARIES_CUSTOM
            }
        };
        out.transfer_function = match self.transfer_function {
            TransferFunction::Bt709 => sys::JXL_TRANSFER_FUNCTION_709,
            TransferFunction::Unknown => sys::JXL_TRANSFER_FUNCTION_UNKNOWN,
            TransferFunction::Linear => sys::JXL_TRANSFER_FUNCTION_LINEAR,
            TransferFunction::Srgb => sys::JXL_TRANSFER_FUNCTION_SRGB,
            TransferFunction::Pq => sys::JXL_TRANSFER_FUNCTION_PQ,
            TransferFunction::Dci => sys::JXL_TRANSFER_FUNCTION_DCI,
            TransferFunction::Hlg => sys::JXL_TRANSFER_FUNCTION_HLG,
            TransferFunction::Gamma(gamma) => {
                out.gamma = gamma;
                sys::JXL_TRANSFER_FUNCTION_GAMMA
            }
        };
        out
    }

    /// `None` for a value this libjxl version doesn't define.
    pub(crate) fn from_sys(e: &sys::JxlColorEncoding) -> Option<Self> {
        let color_space = match e.color_space {
            sys::JXL_COLOR_SPACE_RGB => ColorSpace::Rgb,
            sys::JXL_COLOR_SPACE_GRAY => ColorSpace::Gray,
            sys::JXL_COLOR_SPACE_XYB => ColorSpace::Xyb,
            sys::JXL_COLOR_SPACE_UNKNOWN => ColorSpace::Unknown,
            _ => return None,
        };
        Some(Self {
            color_space,
            white_point: match e.white_point {
                sys::JXL_WHITE_POINT_D65 => WhitePoint::D65,
                sys::JXL_WHITE_POINT_E => WhitePoint::E,
                sys::JXL_WHITE_POINT_DCI => WhitePoint::Dci,
                sys::JXL_WHITE_POINT_CUSTOM => WhitePoint::Custom {
                    x: e.white_point_xy[0],
                    y: e.white_point_xy[1],
                },
                _ => return None,
            },
            primaries: match e.primaries {
                // libjxl leaves a gray space's primaries unset (0).
                _ if color_space == ColorSpace::Gray => Primaries::Srgb,
                sys::JXL_PRIMARIES_SRGB => Primaries::Srgb,
                sys::JXL_PRIMARIES_2100 => Primaries::Bt2100,
                sys::JXL_PRIMARIES_P3 => Primaries::P3,
                sys::JXL_PRIMARIES_CUSTOM => Primaries::Custom {
                    red: e.primaries_red_xy,
                    green: e.primaries_green_xy,
                    blue: e.primaries_blue_xy,
                },
                _ => return None,
            },
            transfer_function: match e.transfer_function {
                sys::JXL_TRANSFER_FUNCTION_709 => TransferFunction::Bt709,
                sys::JXL_TRANSFER_FUNCTION_UNKNOWN => TransferFunction::Unknown,
                sys::JXL_TRANSFER_FUNCTION_LINEAR => TransferFunction::Linear,
                sys::JXL_TRANSFER_FUNCTION_SRGB => TransferFunction::Srgb,
                sys::JXL_TRANSFER_FUNCTION_PQ => TransferFunction::Pq,
                sys::JXL_TRANSFER_FUNCTION_DCI => TransferFunction::Dci,
                sys::JXL_TRANSFER_FUNCTION_HLG => TransferFunction::Hlg,
                sys::JXL_TRANSFER_FUNCTION_GAMMA => TransferFunction::Gamma(e.gamma),
                _ => return None,
            },
            rendering_intent: match e.rendering_intent {
                sys::JXL_RENDERING_INTENT_PERCEPTUAL => RenderingIntent::Perceptual,
                sys::JXL_RENDERING_INTENT_RELATIVE => RenderingIntent::Relative,
                sys::JXL_RENDERING_INTENT_SATURATION => RenderingIntent::Saturation,
                sys::JXL_RENDERING_INTENT_ABSOLUTE => RenderingIntent::Absolute,
                _ => return None,
            },
        })
    }
}

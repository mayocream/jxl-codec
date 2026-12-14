//! Metadata boxes of the JPEG XL container.

/// What a metadata box holds, by its box type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetadataKind {
    /// `Exif`.
    Exif,
    /// `xml `: XMP.
    Xmp,
    /// `jumb`: a JUMBF superbox, such as C2PA's.
    Jumbf,
    /// An application's own box type; libjxl refuses ones starting with
    /// `jxl` or `JXL`.
    Other([u8; 4]),
}

/// A metadata box. Exif data starts at its TIFF header (`II*\0` or
/// `MM\0*`): the offset field the box adds before it is written and read
/// here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metadata {
    pub kind: MetadataKind,
    pub data: Vec<u8>,
}

impl MetadataKind {
    pub(crate) fn box_type(self) -> [u8; 4] {
        match self {
            Self::Exif => *b"Exif",
            Self::Xmp => *b"xml ",
            Self::Jumbf => *b"jumb",
            Self::Other(kind) => kind,
        }
    }

    /// `None` for the boxes that hold the image itself rather than
    /// metadata.
    pub(crate) fn from_box_type(kind: [u8; 4]) -> Option<Self> {
        match &kind {
            b"Exif" => Some(Self::Exif),
            b"xml " => Some(Self::Xmp),
            b"jumb" => Some(Self::Jumbf),
            b"ftyp" | b"jbrd" | b"jhgm" => None,
            [b'j' | b'J', b'x' | b'X', b'l' | b'L', _] => None,
            _ => Some(Self::Other(kind)),
        }
    }
}

impl Metadata {
    /// The box's contents.
    pub(crate) fn to_box(&self) -> Vec<u8> {
        match self.kind {
            // The TIFF header follows the offset field directly.
            MetadataKind::Exif => [&[0, 0, 0, 0], self.data.as_slice()].concat(),
            _ => self.data.clone(),
        }
    }

    /// The metadata in a box's contents; an Exif box whose offset field
    /// points outside it is kept as it is.
    pub(crate) fn from_box(kind: MetadataKind, mut contents: Vec<u8>) -> Self {
        if kind == MetadataKind::Exif
            && let Some(offset) = contents.first_chunk::<4>()
        {
            let start = 4usize.saturating_add(u32::from_be_bytes(*offset) as usize);
            if start <= contents.len() {
                contents.drain(..start);
            }
        }
        Self {
            kind,
            data: contents,
        }
    }
}

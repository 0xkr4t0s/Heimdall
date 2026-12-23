//! Layer 1 of the Heimdall backend (docs/02 §5.1, ADR-0043): image and geometry arithmetic with no
//! network, database or process. Port of `core/imaging.py`, `core/solar.py`, `core/tilemath.py` and
//! `ai/images.py`.
//!
//! - [`phash`]: the perceptual hash of evidence images, bit for bit as the Python reference
//!   (03 §4, MV-002, MV-004, MV-014).
//! - [`vision`]: images for vision prompts, re-encoded with nothing but pixels (AI-008, ADR-0030).
//! - [`tilemath`]: Web Mercator tile arithmetic.
//! - [`solar`]: the subsolar point and the sun's azimuth and elevation (GEO-012).
//!
//! Decoding follows Pillow, which the Python code reads images with: the first frame only, Pillow's
//! decompression-bomb limits checked before any pixel is decoded, Pillow's grey conversion and its
//! Lanczos resize ported from its C source.

mod decode;
pub mod phash;
mod pytext;
mod resample;
pub mod solar;
pub mod tilemath;
pub mod vision;

pub use decode::{DecodeError, PILLOW_MAX_IMAGE_PIXELS};
pub use phash::{distance, phash, phash_or_none, phash_path};
pub use vision::{
    ImageLimits, ImagePart, MediaType, SmallPicture, assert_metadata_free, prepare_image, small_picture,
};

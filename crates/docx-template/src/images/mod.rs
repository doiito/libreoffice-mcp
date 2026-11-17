//! Native image value validation and package injection. No file or network I/O.
mod append;
mod context;
mod geometry;
mod normalize;
mod validate;
mod value;
pub(crate) use append::resolve as resolve_part;
pub(crate) use context::{Binding, Context, Frame};
pub use context::{ImageAudit, ImagePackageChange, ImagePartKind};
pub(crate) use geometry::Picture;
pub use geometry::PictureMeta;
pub(crate) use geometry::inline;
pub(crate) use geometry::inspect as inspect_picture;
pub(crate) use validate::output as validate_output;
pub(crate) use validate::targets as validate_targets;
pub use value::{ImageFit, ImageValue};
pub(crate) use value::{MAX_IMAGE_VALUES, MAX_REQUEST_IMAGE_BYTES, MAX_REQUEST_IMAGE_PIXELS};

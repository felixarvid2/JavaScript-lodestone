//! Scripts compiled while the program was built. Boa has nothing like it.
//!
//! A build script compiles the program's own scripts with [`compile`], and
//! the program passes them to [`install`] once. [`Script::parse`] then loads
//! the image of a source it has one for instead of compiling the source; it
//! does the same thing otherwise.
//!
//! [`Script::parse`]: crate::Script::parse

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use crate::script::UNNAMED;

/// A script and its compiled form.
#[derive(Clone, Copy, Debug)]
pub struct Image {
    pub source: &'static str,
    /// The path the program parses it with.
    pub path: Option<&'static str>,
    pub image: &'static [u8],
}

/// The images by the length of their source.
static IMAGES: OnceLock<HashMap<usize, Vec<Image>>> = OnceLock::new();

/// Compiles `source`, which the program parses with `path`. The error is the
/// script's.
pub fn compile(source: &str, path: Option<&str>) -> Result<Vec<u8>, String> {
    let filename = path.unwrap_or(UNNAMED);
    quickjs_oxide::engine::api::image::compile_script_image(source.as_bytes(), filename)
}

/// Makes `images` known to every context of the process. Only the first call
/// has an effect.
pub fn install(images: &'static [Image]) {
    IMAGES.get_or_init(|| {
        let mut by_length: HashMap<usize, Vec<Image>> = HashMap::new();
        for image in images {
            by_length
                .entry(image.source.len())
                .or_default()
                .push(*image);
        }
        by_length
    });
}

/// The image of `source` with `path`, if one is installed.
pub(crate) fn find(source: &[u8], path: Option<&Path>) -> Option<&'static [u8]> {
    IMAGES
        .get()?
        .get(&source.len())?
        .iter()
        .find(|image| image.path.map(Path::new) == path && image.source.as_bytes() == source)
        .map(|image| image.image)
}

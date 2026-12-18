//! File media shared by native and web renderers.
use crate::beneath;
use std::{
    fs::File,
    path::{Component, Path},
};
use walkdir::cursor::Dir;
pub(crate) const MAX_MEDIA_BYTES: u64 = 8 * 1024 * 1024;
/// The media type a local file's extension names, for the media a browser
/// draws. One table, so the type a file is offered under and the types
/// the media policy admits cannot disagree.
pub(crate) const MEDIA_TYPES_BY_EXTENSION: [(&str, &str); 12] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("webp", "image/webp"),
    ("gif", "image/gif"),
    ("mp4", "video/mp4"),
    ("webm", "video/webm"),
    ("mp3", "audio/mpeg"),
    ("m4a", "audio/mp4"),
    ("ogg", "audio/ogg"),
    ("oga", "audio/ogg"),
    ("wav", "audio/wav"),
];

/// The media type `path`'s extension names, when it names one of the media
/// the media policy knows.
pub(crate) fn media_type_of(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    MEDIA_TYPES_BY_EXTENSION
        .iter()
        .find(|(candidate, _)| *candidate == extension)
        .map(|(_, media_type)| *media_type)
}

/// Hold each ancestor open while resolving the next single path component.
pub(crate) fn open_file_beneath(mut directory: Dir, relative: &Path) -> Option<File> {
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return None;
        };
        if components.peek().is_some() {
            directory = beneath::open_dir(&directory, Path::new(name)).ok()?;
        } else {
            return beneath::open_file(&directory, Path::new(name)).ok();
        }
    }
    None
}

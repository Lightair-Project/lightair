//! The wording for a file Lightair can't read, in one place: the Editor (a clip, the import's
//! note) and Studio (a media source's layer row, canvas box and Inspector line) both say it
//! through [`describe`] or [`describe_source`]. A reason becomes one short line and a tooltip
//! that says what to do.

use gpui_kit::SharedString;
use lightair_host::media_source::CantRead;
use lightair_render::unreadable::Cause;

/// A reason, as people read it: the line on screen and what to do (the ⓘ).
#[derive(Clone)]
pub(crate) struct Described {
    pub line: SharedString,
    pub tip: SharedString,
}

const CONVERT: &str = "Convert it to MP4 (H.264) or MOV (ProRes) first.";

/// A format Lightair doesn't read, by the name people know it by.
fn format_words(name: &str) -> (String, String) {
    match name {
        "AVI" => ("AVI files can't be read.".into(), "Export it as MP4 from the app that made it.".into()),
        "Windows Media" => ("Windows Media files can't be read.".into(), CONVERT.into()),
        "Flash video" => ("Flash video files can't be read.".into(), CONVERT.into()),
        "MPEG program stream" => ("MPEG program stream files can't be read.".into(), CONVERT.into()),
        "unknown" => ("This kind of file can't be read.".into(), CONVERT.into()),
        other => (format!("{other} files can't be read."), CONVERT.into()),
    }
}

fn missing() -> (String, String) {
    ("The file isn't there.".into(), "It was moved or deleted. Replace file… points the clip at it again.".into())
}

fn codec_words(c: &str) -> (String, String) {
    if c == "HEVC" {
        ("This computer's graphics can't decode HEVC video.".to_string(), "Convert it to H.264 first.".into())
    } else {
        (format!("{c} can't be decoded on this computer."), format!("This file uses {c}. {CONVERT}"))
    }
}

fn damaged(partly: bool) -> (String, String) {
    if partly {
        (
            "This file is damaged; showing what could be read.".into(),
            "Export or copy it again from where it came from.".into(),
        )
    } else {
        ("This file is damaged.".into(), "Export or copy it again from where it came from.".into())
    }
}

fn made((line, tip): (String, String)) -> Described {
    Described { line: line.into(), tip: tip.into() }
}

/// A reason in words (the Editor's): one short line, and the tooltip that says what to do.
pub(crate) fn describe(cause: &Cause) -> Described {
    made(match cause {
        Cause::Missing => missing(),
        Cause::Format(f) => format_words(f.name()),
        Cause::Codec(c) => codec_words(c),
        Cause::Damaged(_) => damaged(false),
        Cause::Other(_) => ("This file can't be read.".into(), CONVERT.into()),
    })
}

/// The same words for what the host says about a media source's file (Studio).
pub(crate) fn describe_source(why: &CantRead) -> Described {
    made(match why {
        CantRead::Missing => {
            ("The file isn't there.".into(), "It was moved or deleted. Replace… points the source at it again.".into())
        }
        CantRead::Unsupported(name) => format_words(name),
        CantRead::NoDecoder(c) => codec_words(c),
        CantRead::Damaged { partly } => damaged(*partly),
    })
}

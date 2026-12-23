use std::io::Read;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const HEADER_BYTES: u64 = 8192;

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "What a file is, judged by its content.")]
pub enum FileKind {
    #[orca(description = "EPUB, MOBI/AZW and similar books.")]
    Ebook,
    #[orca(description = "CBZ/CBR/CB7 comic archives.")]
    Comic,
    #[orca(description = "M4B and other audiobook containers.")]
    Audiobook,
    #[orca(description = "Audio tracks (MP3, FLAC, Ogg, M4A, WAV).")]
    Music,
    #[orca(description = "Video containers (MKV, WebM, MP4, AVI).")]
    Video,
    #[orca(description = "Images (JPEG, PNG, GIF, WebP, TIFF, BMP).")]
    Image,
    #[orca(description = "Subtitles (SRT, ASS/SSA, WebVTT).")]
    Subtitle,
    #[orca(description = "Documents (PDF, office formats, plain prose).")]
    Document,
    #[orca(description = "Archives (zip, tar, gzip, xz, zstd, bzip2, rar, 7z).")]
    Archive,
    #[orca(description = "Backup artifacts (.bak, dumps, snapshots).")]
    Backup,
    #[orca(description = "Configuration files (YAML, TOML, JSON, INI, env).")]
    Config,
    #[orca(description = "Source code.")]
    Code,
    #[orca(description = "Executables and shared libraries (ELF, Mach-O, PE).")]
    Executable,
    #[orca(description = "Database files (SQLite).")]
    Database,
    #[orca(description = "Other plain text.")]
    Text,
    #[default]
    #[orca(description = "Unrecognised content.")]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "The extension claims one kind but the content is another.")]
pub struct KindMismatch {
    pub by_extension: FileKind,
    pub by_content: FileKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindReport {
    pub kind: FileKind,
    pub mismatch: Option<KindMismatch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Content {
    Zip,
    Epub,
    Rar,
    SevenZip,
    Tar,
    Compressed,
    Pdf,
    Mobi,
    Mp4Audiobook,
    Mp4Audio,
    Mp4Video,
    Matroska,
    Avi,
    Wav,
    Audio,
    Image,
    Elf,
    MachO,
    Pe,
    Sqlite,
    WebVtt,
    Text,
    Unknown,
}

impl Content {
    const fn kind(self) -> FileKind {
        match self {
            Self::Zip | Self::Rar | Self::SevenZip | Self::Tar | Self::Compressed => {
                FileKind::Archive
            }
            Self::Epub | Self::Mobi => FileKind::Ebook,
            Self::Pdf => FileKind::Document,
            Self::Mp4Audiobook => FileKind::Audiobook,
            Self::Mp4Audio | Self::Wav | Self::Audio => FileKind::Music,
            Self::Mp4Video | Self::Matroska | Self::Avi => FileKind::Video,
            Self::Image => FileKind::Image,
            Self::Elf | Self::MachO | Self::Pe => FileKind::Executable,
            Self::Sqlite => FileKind::Database,
            Self::WebVtt => FileKind::Subtitle,
            Self::Text => FileKind::Text,
            Self::Unknown => FileKind::Other,
        }
    }

    const fn supports(self, claimed: FileKind) -> bool {
        match claimed {
            FileKind::Comic => matches!(self, Self::Zip | Self::Rar | Self::SevenZip),
            FileKind::Ebook => matches!(self, Self::Epub | Self::Mobi | Self::Pdf),
            FileKind::Document => matches!(self, Self::Pdf | Self::Zip | Self::Text),
            FileKind::Audiobook => {
                matches!(self, Self::Mp4Audiobook | Self::Mp4Audio | Self::Audio)
            }
            FileKind::Music => matches!(self, Self::Mp4Audio | Self::Wav | Self::Audio),
            FileKind::Video => matches!(self, Self::Mp4Video | Self::Matroska | Self::Avi),
            FileKind::Backup => !matches!(self, Self::Unknown),
            FileKind::Subtitle | FileKind::Config | FileKind::Code | FileKind::Text => {
                matches!(self, Self::Text | Self::WebVtt)
            }
            FileKind::Archive => {
                matches!(
                    self,
                    Self::Zip | Self::Rar | Self::SevenZip | Self::Tar | Self::Compressed
                )
            }
            FileKind::Image => matches!(self, Self::Image),
            FileKind::Executable => matches!(self, Self::Elf | Self::MachO | Self::Pe),
            FileKind::Database => matches!(self, Self::Sqlite),
            FileKind::Other => true,
        }
    }
}

fn claimed_by_extension(path: &Path) -> Option<FileKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let kind = match ext.as_str() {
        "epub" | "mobi" | "azw" | "azw3" | "fb2" => FileKind::Ebook,
        "cbz" | "cbr" | "cb7" => FileKind::Comic,
        "m4b" => FileKind::Audiobook,
        "mp3" | "flac" | "ogg" | "opus" | "m4a" | "wav" | "aac" => FileKind::Music,
        "mkv" | "webm" | "mp4" | "m4v" | "avi" | "mov" => FileKind::Video,
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "tif" | "tiff" | "bmp" => FileKind::Image,
        "srt" | "ass" | "ssa" | "vtt" | "sub" => FileKind::Subtitle,
        "pdf" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" | "md" | "rst" => {
            FileKind::Document
        }
        "zip" | "tar" | "gz" | "tgz" | "xz" | "zst" | "bz2" | "rar" | "7z" => FileKind::Archive,
        "bak" | "dump" | "pxar" | "vma" | "snap" => FileKind::Backup,
        "yaml" | "yml" | "toml" | "json" | "ini" | "conf" | "cfg" | "env" | "xml" => {
            FileKind::Config
        }
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "c" | "h" | "cpp" | "hpp" | "java"
        | "kt" | "swift" | "rb" | "sh" | "zsh" | "bash" | "sql" | "css" | "html" | "vue" => {
            FileKind::Code
        }
        "txt" | "log" | "csv" => FileKind::Text,
        "so" | "dylib" | "exe" | "dll" => FileKind::Executable,
        "db" | "sqlite" | "sqlite3" => FileKind::Database,
        _ => return None,
    };
    Some(kind)
}

fn starts(head: &[u8], at: usize, magic: &[u8]) -> bool {
    head.get(at..at.saturating_add(magic.len())) == Some(magic)
}

fn mp4_content(head: &[u8]) -> Content {
    match head.get(8..12) {
        Some(b"M4B " | b"M4P ") => Content::Mp4Audiobook,
        Some(b"M4A ") => Content::Mp4Audio,
        _ => Content::Mp4Video,
    }
}

fn riff_content(head: &[u8]) -> Content {
    match head.get(8..12) {
        Some(b"WEBP") => Content::Image,
        Some(b"AVI ") => Content::Avi,
        Some(b"WAVE") => Content::Wav,
        _ => Content::Unknown,
    }
}

fn zip_content(head: &[u8]) -> Content {
    if starts(head, 30, b"mimetypeapplication/epub+zip") {
        Content::Epub
    } else {
        Content::Zip
    }
}

fn is_text(head: &[u8]) -> bool {
    if head.contains(&0) {
        return false;
    }
    match std::str::from_utf8(head) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none(),
    }
}

fn is_mp3_frame(head: &[u8]) -> bool {
    head.first() == Some(&0xff) && head.get(1).is_some_and(|b| b & 0xe0 == 0xe0)
}

fn sniff(head: &[u8]) -> Content {
    let checks: [(usize, &[u8], Content); 18] = [
        (0, b"PK\x03\x04", zip_content(head)),
        (0, b"Rar!\x1a\x07", Content::Rar),
        (0, b"7z\xbc\xaf\x27\x1c", Content::SevenZip),
        (257, b"ustar", Content::Tar),
        (0, b"\x1f\x8b", Content::Compressed),
        (0, b"\xfd7zXZ\x00", Content::Compressed),
        (0, b"\x28\xb5\x2f\xfd", Content::Compressed),
        (0, b"%PDF-", Content::Pdf),
        (60, b"BOOKMOBI", Content::Mobi),
        (4, b"ftyp", mp4_content(head)),
        (0, b"\x1a\x45\xdf\xa3", Content::Matroska),
        (0, b"RIFF", riff_content(head)),
        (0, b"fLaC", Content::Audio),
        (0, b"OggS", Content::Audio),
        (0, b"ID3", Content::Audio),
        (0, b"\x7fELF", Content::Elf),
        (0, b"SQLite format 3\x00", Content::Sqlite),
        (0, b"WEBVTT", Content::WebVtt),
    ];
    let images: [&[u8]; 5] = [
        b"\xff\xd8\xff",
        b"\x89PNG\r\n\x1a\n",
        b"GIF8",
        b"II*\x00",
        b"MM\x00*",
    ];
    let mach_o: [&[u8]; 4] = [
        b"\xcf\xfa\xed\xfe",
        b"\xce\xfa\xed\xfe",
        b"\xfe\xed\xfa\xcf",
        b"\xca\xfe\xba\xbe",
    ];
    if let Some((_, _, content)) = checks
        .iter()
        .find(|(at, magic, _)| starts(head, *at, magic))
    {
        return *content;
    }
    if images.iter().any(|m| head.starts_with(m)) {
        return Content::Image;
    }
    if mach_o.iter().any(|m| head.starts_with(m)) {
        return Content::MachO;
    }
    if is_mp3_frame(head) {
        return Content::Audio;
    }
    if is_text(head) {
        return Content::Text;
    }
    if head.starts_with(b"BZh") {
        return Content::Compressed;
    }
    if head.starts_with(b"BM") {
        return Content::Image;
    }
    if head.starts_with(b"MZ") {
        return Content::Pe;
    }
    Content::Unknown
}

#[must_use]
pub fn classify(path: &Path, head: &[u8]) -> KindReport {
    let content = sniff(head);
    match claimed_by_extension(path) {
        Some(claimed) if content.supports(claimed) => KindReport {
            kind: claimed,
            mismatch: None,
        },
        Some(claimed) => KindReport {
            kind: content.kind(),
            mismatch: Some(KindMismatch {
                by_extension: claimed,
                by_content: content.kind(),
            }),
        },
        None => KindReport {
            kind: content.kind(),
            mismatch: None,
        },
    }
}

pub fn detect(path: &Path) -> std::io::Result<KindReport> {
    let mut head = Vec::new();
    std::fs::File::open(path)?
        .take(HEADER_BYTES)
        .read_to_end(&mut head)?;
    Ok(classify(path, &head))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind_of(name: &str, head: &[u8]) -> KindReport {
        classify(Path::new(name), head)
    }

    fn epub_head() -> Vec<u8> {
        let mut head = b"PK\x03\x04".to_vec();
        head.resize(30, 0);
        head.extend_from_slice(b"mimetypeapplication/epub+zip");
        head
    }

    #[test]
    fn content_decides_and_agreeing_extensions_refine() {
        assert_eq!(kind_of("a.epub", &epub_head()).kind, FileKind::Ebook);
        assert_eq!(kind_of("a.cbz", b"PK\x03\x04rest").kind, FileKind::Comic);
        assert_eq!(kind_of("a.zip", b"PK\x03\x04rest").kind, FileKind::Archive);
        assert_eq!(
            kind_of("book.m4b", b"\0\0\0\x20ftypM4B \0\0").kind,
            FileKind::Audiobook
        );
        assert_eq!(
            kind_of("a.mkv", b"\x1a\x45\xdf\xa3....").kind,
            FileKind::Video
        );
        assert_eq!(
            kind_of("noext", b"\x89PNG\r\n\x1a\nxxxx").kind,
            FileKind::Image
        );
        assert_eq!(
            kind_of("a.srt", b"1\n00:00:01,000 --> 00:00:02,000\nhi\n").kind,
            FileKind::Subtitle
        );
        assert_eq!(
            kind_of("a.toml", b"[package]\nname = \"x\"\n").kind,
            FileKind::Config
        );
        assert_eq!(kind_of("a.rs", b"fn main() {}\n").kind, FileKind::Code);
        assert_eq!(
            kind_of("orca.db", b"SQLite format 3\x00....").kind,
            FileKind::Database
        );
        assert_eq!(kind_of("x.bak", b"\x1f\x8b\x08\x00").kind, FileKind::Backup);
    }

    #[test]
    fn a_lying_extension_is_flagged() {
        let report = kind_of("movie.mkv", b"%PDF-1.7\n");
        assert_eq!(report.kind, FileKind::Document);
        assert_eq!(
            report.mismatch,
            Some(KindMismatch {
                by_extension: FileKind::Video,
                by_content: FileKind::Document,
            })
        );
        assert!(
            kind_of("comic.cbz", b"\x89PNG\r\n\x1a\n")
                .mismatch
                .is_some()
        );
    }

    #[test]
    fn binary_without_magic_is_other_and_utf8_prefixes_are_text() {
        assert_eq!(kind_of("blob", b"\x00\x01\x02\x03").kind, FileKind::Other);
        assert_eq!(
            kind_of("notes", "caf\u{e9}".as_bytes()).kind,
            FileKind::Text
        );
        let truncated = "\u{e9}"
            .as_bytes()
            .get(..1)
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        assert_eq!(kind_of("notes", &truncated).kind, FileKind::Text);
    }
}

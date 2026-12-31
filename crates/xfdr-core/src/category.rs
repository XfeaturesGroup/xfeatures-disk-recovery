//! File types as people think of them.

use serde::{Deserialize, Serialize};

use crate::text::Lang;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Category {
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Code,
    Database,
    Mail,
    Executable,
    Font,
    System,
    Other,
    Folder,
}

impl Category {
    pub const ALL: [Category; 13] = [
        Category::Image,
        Category::Video,
        Category::Audio,
        Category::Document,
        Category::Archive,
        Category::Code,
        Category::Database,
        Category::Mail,
        Category::Executable,
        Category::Font,
        Category::System,
        Category::Other,
        Category::Folder,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Category::Image => "image",
            Category::Video => "video",
            Category::Audio => "audio",
            Category::Document => "document",
            Category::Archive => "archive",
            Category::Code => "code",
            Category::Database => "database",
            Category::Mail => "mail",
            Category::Executable => "executable",
            Category::Font => "font",
            Category::System => "system",
            Category::Other => "other",
            Category::Folder => "folder",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let s = s.to_ascii_lowercase();
        Self::ALL.into_iter().find(|c| c.name() == s || format!("{}s", c.name()) == s)
    }

    pub fn of_name(name: &str) -> Self {
        Self::of_ext(extension(name))
    }

    pub fn of_ext(ext: &str) -> Self {
        let e = ext.to_ascii_lowercase();
        match e.as_str() {
            "jpg" | "jpeg" | "jpe" | "jfif" | "png" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "heic" | "heif" | "avif" | "jxl" | "psd" | "psb" | "ico" | "svg" | "ai" | "eps"
            | "cr2" | "cr3" | "crw" | "nef" | "nrw" | "arw" | "srf" | "sr2" | "dng" | "orf" | "rw2" | "raf" | "pef" | "srw" | "raw" | "xcf" | "kra" | "clip" | "tga" | "dds"
            | "exr" | "hdr" | "jp2" | "indd" | "cdr" | "fig" | "sketch" | "afphoto" | "afdesign" | "xmp" => Category::Image,
            "mp4" | "m4v" | "mov" | "mkv" | "webm" | "avi" | "wmv" | "asf" | "flv" | "mpg" | "mpeg" | "m2ts" | "mts" | "vob" | "3gp" | "3g2" | "ogv" | "insv" | "lrv" | "braw"
            | "r3d" | "mxf" | "srt" | "prproj" | "aep" | "drp" => Category::Video,
            "mp3" | "wav" | "flac" | "ogg" | "oga" | "opus" | "m4a" | "aac" | "wma" | "aif" | "aiff" | "mid" | "midi" | "ape" | "alac" | "amr" | "flp" | "als" | "cue" => {
                Category::Audio
            }
            "doc" | "docx" | "docm" | "dot" | "dotx" | "xls" | "xlsx" | "xlsm" | "xlsb" | "ppt" | "pptx" | "pps" | "ppsx" | "odt" | "ods" | "odp" | "odg" | "pdf" | "rtf"
            | "txt" | "md" | "csv" | "tsv" | "epub" | "fb2" | "mobi" | "azw3" | "djvu" | "tex" | "pages" | "numbers" | "key" | "one" | "vsd" | "vsdx" | "pub" | "wpd" | "log"
            | "dwg" | "dxf" | "ole" => Category::Document,
            "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "lz4" | "lzma" | "cab" | "iso" | "img" | "dmg" | "vhd" | "vhdx" | "vmdk" | "vdi" | "qcow2"
            | "wim" | "arj" | "lzh" | "jar" | "apk" | "ipa" | "bak" => Category::Archive,
            "rs" | "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "cs" | "java" | "kt" | "kts" | "swift" | "go" | "py" | "ipynb" | "rb" | "php" | "js" | "mjs" | "cjs" | "ts"
            | "tsx" | "jsx" | "vue" | "svelte" | "html" | "htm" | "css" | "scss" | "less" | "sh" | "bash" | "ps1" | "bat" | "cmd" | "lua" | "pl" | "r" | "scala" | "dart"
            | "zig" | "asm" | "s" | "json" | "jsonl" | "yaml" | "yml" | "toml" | "xml" | "ini" | "cfg" | "conf" | "env" | "gradle" | "sln" | "csproj" | "cmake" | "mk"
            | "proto" | "graphql" | "tf" | "blend" | "unity" | "prefab" | "uasset" | "stl" | "obj" | "fbx" | "step" | "gcode" | "patch" | "diff" => Category::Code,
            "sqlite" | "sqlite3" | "db" | "db3" | "sql" | "mdb" | "accdb" | "dbf" | "mdf" | "ldf" | "ibd" | "frm" | "myd" | "myi" | "kdbx" | "kdb" | "1cd" | "wallet" | "dat"
            | "pem" | "crt" | "cer" | "pfx" | "p12" | "ppk" | "gpg" | "asc" | "ovpn" => Category::Database,
            "eml" | "msg" | "pst" | "ost" | "mbox" | "emlx" | "ics" | "vcf" | "dbx" => Category::Mail,
            "exe" | "dll" | "msi" | "msix" | "appx" | "elf" | "so" | "deb" | "rpm" | "appimage" | "class" | "wasm" | "scr" | "com" | "o" | "a" | "lib" => Category::Executable,
            "ttf" | "otf" | "woff" | "woff2" | "ttc" | "eot" => Category::Font,
            "sys" | "drv" | "inf" | "cat" | "mui" | "tmp" | "temp" | "etl" | "evtx" | "evt" | "pf" | "lnk" | "url" | "reg" | "regf" | "dmp" | "mdmp" | "cache" | "lock" | "pid"
            | "swp" | "ldb" | "manifest" | "nls" | "ko" | "torrent" => Category::System,
            _ => Category::Other,
        }
    }
}

/// Categories put together for people who look for "the photos" or "that
/// document": few enough to choose from at a glance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Family {
    Photo,
    Video,
    Document,
    Sound,
    Mail,
    Archive,
    Data,
    Program,
    Other,
}

impl Family {
    pub const ALL: [Family; 9] = [Family::Photo, Family::Video, Family::Document, Family::Sound, Family::Mail, Family::Archive, Family::Data, Family::Program, Family::Other];

    /// Also the name of the folder when files are sorted by kind.
    pub fn name(self, lang: Lang) -> &'static str {
        match self {
            Family::Photo => lang.pick("Photos", "Фото"),
            Family::Video => lang.pick("Videos", "Видео"),
            Family::Document => lang.pick("Documents", "Документы"),
            Family::Sound => lang.pick("Sound", "Звук"),
            Family::Mail => lang.pick("Mail", "Почта"),
            Family::Archive => lang.pick("Archives and backups", "Архивы и копии"),
            Family::Data => lang.pick("Code and data", "Код и данные"),
            Family::Program => lang.pick("Programs", "Программы"),
            Family::Other => lang.pick("Other", "Прочее"),
        }
    }

    pub fn of(c: Category) -> Self {
        match c {
            Category::Image => Family::Photo,
            Category::Video => Family::Video,
            Category::Document => Family::Document,
            Category::Audio => Family::Sound,
            Category::Mail => Family::Mail,
            Category::Archive => Family::Archive,
            Category::Code | Category::Database => Family::Data,
            Category::Executable | Category::Font | Category::System => Family::Program,
            Category::Other | Category::Folder => Family::Other,
        }
    }
}

/// The extension without the dot; "" when there is none.
pub fn extension(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 12 && !ext.contains(['/', ' ']) => ext,
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions() {
        assert_eq!(extension("a.tar.gz"), "gz");
        assert_eq!(extension(".bashrc"), "");
        assert_eq!(extension("noext"), "");
        assert_eq!(extension("v1. final draft"), "");
        assert_eq!(Category::of_name("Фото.JPG"), Category::Image);
        assert_eq!(Category::parse("Images"), Some(Category::Image));
    }
}

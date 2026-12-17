use crate::design::*;
use gpui::Rgba;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileCategory {
    Code,
    Data,
    Docs,
    Config,
    Media,
    Other,
}

impl FileCategory {
    pub const ALL: [Self; 6] = [
        Self::Code,
        Self::Data,
        Self::Docs,
        Self::Config,
        Self::Media,
        Self::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Code => "Code",
            Self::Data => "Benchmarks & Data",
            Self::Docs => "Docs & Notes",
            Self::Config => "Config & Build",
            Self::Media => "Media & Assets",
            Self::Other => "Other",
        }
    }

    pub fn icon(self) -> Glyph {
        match self {
            Self::Code => ICON_FILE_CODE,
            Self::Data => CAT_DATA,
            Self::Docs => CAT_DOCS,
            Self::Config => CAT_CONFIG,
            Self::Media => CAT_MEDIA,
            Self::Other => ICON_FILE,
        }
    }

    /// Softened toward the text color, so a long list does not turn into confetti.
    pub fn color(self) -> Rgba {
        let hue = match self {
            Self::Code => accent::base(),
            Self::Data => semantic::success(),
            Self::Docs => semantic::info(),
            Self::Config => semantic::warning(),
            Self::Media => semantic::collaboration(),
            Self::Other => return text::muted(),
        };
        mix(hue, text::secondary(), 0.35)
    }
}

pub fn categorize_file(path: &str) -> FileCategory {
    let p = Path::new(path);
    let file_name = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(
        file_name.as_str(),
        "dockerfile"
            | "makefile"
            | "cargo.lock"
            | ".gitignore"
            | ".env"
            | "justfile"
            | "cmakelists.txt"
    ) {
        return FileCategory::Config;
    }
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some(
            "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "c" | "h" | "cpp"
            | "cc" | "cxx" | "hpp" | "java" | "cs" | "swift" | "kt" | "zig" | "sql" | "sh" | "bash"
            | "ps1" | "html" | "css" | "scss" | "glsl" | "wgsl" | "lua" | "rb" | "php",
        ) => FileCategory::Code,
        Some(
            "csv" | "tsv" | "json" | "jsonl" | "ndjson" | "parquet" | "bench" | "dat" | "arrow",
        ) => FileCategory::Data,
        Some("md" | "markdown" | "txt" | "rst" | "pdf" | "adoc" | "org" | "rtf") => {
            FileCategory::Docs
        }
        Some(
            "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" | "env" | "lock" | "xml" | "plist",
        ) => FileCategory::Config,
        Some(
            "png" | "jpg" | "jpeg" | "webp" | "avif" | "svg" | "gif" | "tga" | "bmp" | "ico"
            | "wav" | "mp3" | "flac" | "ogg" | "opus" | "mp4" | "mov" | "webm" | "ttf" | "otf"
            | "woff" | "woff2",
        ) => FileCategory::Media,
        _ => FileCategory::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn categorizes_project_files_into_meaningful_subcategories() {
        assert_eq!(categorize_file("src/main.rs"), FileCategory::Code);
        assert_eq!(
            categorize_file("benchmarks/latency.csv"),
            FileCategory::Data
        );
        assert_eq!(categorize_file("results/run.jsonl"), FileCategory::Data);
        assert_eq!(categorize_file("docs/architecture.md"), FileCategory::Docs);
        assert_eq!(categorize_file("Cargo.toml"), FileCategory::Config);
        assert_eq!(categorize_file("Dockerfile"), FileCategory::Config);
        assert_eq!(categorize_file("assets/wave.png"), FileCategory::Media);
        assert_eq!(categorize_file("audio/sample.wav"), FileCategory::Media);
        assert_eq!(categorize_file("archive.bin"), FileCategory::Other);
    }
}

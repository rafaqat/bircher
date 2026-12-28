//! The file that "Save to a file" writes for a meeting. The window makes the Markdown text
//! (`src/export.ts`), and the user chooses the file in the save panel of macOS.

use std::fs;
use std::io::Write;
use std::path::Path;

use crate::day::local_day;
use crate::error::{Error, Result};

/// A longer title is cut: the name of a file has 255 bytes at most, and the panel shows the name.
const MAX_TITLE_CHARS: usize = 80;

/// The file name that the save panel suggests: the title of the meeting and its day, as
/// "Launch review 2026-03-03.md". A character that a file name cannot have becomes a space.
pub fn file_name(title: &str, at_ms: i64) -> String {
    let safe: String = title
        .chars()
        .map(|c| match c {
            '/' | ':' | '\\' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    // A name that starts with a dot is a hidden file.
    let words: Vec<&str> = safe
        .trim_start_matches(['.', ' '])
        .split_whitespace()
        .collect();
    let title: String = words.join(" ").chars().take(MAX_TITLE_CHARS).collect();
    let title = match title.trim_end() {
        "" => "Meeting",
        title => title,
    };
    match local_day(at_ms) {
        Some(day) => format!("{title} {:04}-{:02}-{:02}.md", day.year, day.month, day.day),
        None => format!("{title}.md"),
    }
}

/// Writes the text of an export to the file that the user chose. A file that is there is replaced as one
/// step: a write that fails leaves it as it was. The save panel asked the user before it gave such a path.
///
/// The text goes to a part file first. The part file has a random name and is made new, so a file or a link
/// that another program put in the folder is not written to. It is removed when a step fails. Only the user
/// can read a new file. A file that is replaced keeps its permissions.
pub fn write(path: &Path, text: &str) -> Result<()> {
    let fault = |e: std::io::Error| Error::Invalid(format!("cannot write {}: {e}", path.display()));
    let folder = match path.parent() {
        Some(folder) if path.file_name().is_some() => folder,
        _ => return Err(Error::Invalid(format!("{} is not a file", path.display()))),
    };
    let mut part = tempfile::Builder::new()
        .prefix(".bircher-")
        .suffix(".part")
        .tempfile_in(folder)
        .map_err(fault)?;
    part.write_all(text.as_bytes()).map_err(fault)?;
    if let Ok(there) = fs::metadata(path) {
        part.as_file()
            .set_permissions(there.permissions())
            .map_err(fault)?;
    }
    part.persist(path).map_err(|e| fault(e.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // 3 March 2026, 12:00 UTC. It is the same day in each time zone from UTC-11 to UTC+11.
    const NOON: i64 = 1_772_539_200_000;

    #[test]
    fn the_file_name_has_the_title_and_the_day() {
        assert_eq!(
            file_name("Launch review", NOON),
            "Launch review 2026-03-03.md"
        );
        assert_eq!(
            file_name("  Q3 / budget: draft\\2 ", NOON),
            "Q3 budget draft 2 2026-03-03.md"
        );
        assert_eq!(
            file_name("..hidden\n\tname", NOON),
            "hidden name 2026-03-03.md"
        );
        assert_eq!(
            file_name("Überblick für März", NOON),
            "Überblick für März 2026-03-03.md"
        );
        assert_eq!(file_name(" /: ", NOON), "Meeting 2026-03-03.md");
        let long = file_name(&"word ".repeat(40), NOON);
        assert_eq!(long.chars().count(), 79 + " 2026-03-03.md".len());
        assert!(
            long.starts_with("word word") && long.ends_with("word 2026-03-03.md"),
            "{long}"
        );
    }

    #[test]
    fn a_write_replaces_the_file_and_leaves_no_other_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Launch review 2026-03-03.md");
        write(&path, "# One\n").unwrap();
        write(&path, "# Two\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "# Two\n");
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["Launch review 2026-03-03.md"]);
    }

    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn only_the_user_can_read_a_new_file_and_a_replaced_file_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.md");
        write(&path, "one").unwrap();
        assert_eq!(mode(&path), 0o600);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write(&path, "two").unwrap();
        assert_eq!(mode(&path), 0o644);
        assert_eq!(fs::read_to_string(&path).unwrap(), "two");
    }

    #[test]
    fn a_link_with_the_name_of_an_old_part_file_is_not_written_to() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other.txt");
        fs::write(&other, "not for the export").unwrap();
        std::os::unix::fs::symlink(&other, dir.path().join(".notes.md.part")).unwrap();
        let path = dir.path().join("notes.md");
        write(&path, "the export").unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "not for the export");
        assert_eq!(fs::read_to_string(&path).unwrap(), "the export");
        assert!(!fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[test]
    fn a_write_that_fails_at_the_last_step_leaves_no_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a folder");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("kept.txt"), "kept").unwrap();
        let error = write(&path, "text").unwrap_err().to_string();
        assert!(error.contains("a folder"), "{error}");
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["a folder"]);
        assert_eq!(fs::read_to_string(path.join("kept.txt")).unwrap(), "kept");
    }

    #[test]
    fn a_write_to_a_folder_that_is_not_there_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gone").join("notes.md");
        let error = write(&path, "text").unwrap_err().to_string();
        assert!(error.contains("gone/notes.md"), "{error}");
        assert!(!dir.path().join("gone").exists());
    }
}

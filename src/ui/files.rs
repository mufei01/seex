//! Desktop file-manager helpers for the path boxes: open the folder a path box
//! currently contains, in the system's file manager.

use std::path::{Path, PathBuf};

/// Opens a folder in the desktop's file manager. Returns the offending path
/// when it is not a folder or the file manager could not be started.
pub fn open_folder(path: &str) -> Result<(), String> {
    let trimmed = path.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Err(path.to_string());
    }
    let folder = Path::new(trimmed);
    if !folder.is_dir() {
        return Err(trimmed.to_string());
    }
    // A relative path such as the default `export_export` is resolved here:
    // Explorer would otherwise resolve it against its own folder.
    let absolute = std::path::absolute(folder).unwrap_or_else(|_| folder.to_path_buf());
    #[cfg(target_os = "windows")]
    {
        // Explorer does not take forward slashes in a folder argument — it
        // silently falls back to Documents. Hand it the native backslash path.
        let native = absolute.to_string_lossy().replace('/', "\\");
        std::process::Command::new("explorer")
            .arg(&native)
            .spawn()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&absolute)
            .spawn()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&absolute)
            .spawn()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = absolute;
        Ok(())
    }
}

/// Opens a generated file (the BOM reference workbook or the soldering-map
/// HTML) with the desktop's default application.
pub fn open_file(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err(path.display().to_string());
    }
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(target_os = "windows")]
    {
        let native = absolute.to_string_lossy().replace('/', "\\");
        std::process::Command::new("cmd")
            .args(["/C", "start", "", &native])
            .spawn()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&absolute)
            .spawn()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&absolute)
            .spawn()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = absolute;
        Ok(())
    }
}

/// Resolves what folder a path box should open. A folder value opens itself; a
/// file value (a BOM CSV, a library file, ...) opens the folder that contains
/// it. `file_field` says the box normally holds a file, so a not-yet-existing
/// file still opens its existing parent folder. An empty value or a missing
/// folder gives the offending text back as the error.
pub fn path_box_directory(value: &str, file_field: bool) -> Result<PathBuf, String> {
    let trimmed = value.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return Err(String::new());
    }
    let input = Path::new(trimmed);
    let directory = if input.is_dir() {
        input.to_path_buf()
    } else if file_field || input.is_file() {
        match input.parent() {
            Some(parent) if parent.as_os_str().is_empty() => PathBuf::from("."),
            Some(parent) => parent.to_path_buf(),
            None => return Err(trimmed.to_string()),
        }
    } else {
        // A folder field whose folder is not there: do not silently open its
        // parent instead — report the path the user entered.
        return Err(trimmed.to_string());
    };
    if !directory.is_dir() {
        return Err(trimmed.to_string());
    }
    Ok(directory)
}

/// Opens the directory a path box points at, as described by
/// [`path_box_directory`].
pub fn open_path_box_directory(value: &str, file_field: bool) -> Result<(), String> {
    let directory = path_box_directory(value, file_field)?;
    open_folder(&directory.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::{PathBuf, open_folder, path_box_directory};

    #[test]
    fn opening_a_missing_folder_names_the_missing_path() {
        let missing = "Z:/seex-does-not-exist/definitely-missing";
        assert_eq!(open_folder(missing), Err(missing.to_string()));
    }

    #[test]
    fn a_folder_value_opens_that_folder_and_a_file_value_its_parent() {
        let dir = std::env::temp_dir().join(format!("seex-path-box-{}", std::process::id()));
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let file = sub.join("parts.csv");
        std::fs::write(&file, b"id").unwrap();

        assert_eq!(
            path_box_directory(&sub.to_string_lossy(), false),
            Ok(sub.clone())
        );
        assert_eq!(
            path_box_directory(&file.to_string_lossy(), false),
            Ok(sub.clone())
        );
        // A file field can name a file that is not created yet.
        assert_eq!(
            path_box_directory(&sub.join("new.csv").to_string_lossy(), true),
            Ok(sub.clone())
        );
        // A folder field does not fall back to its parent when it is missing.
        assert_eq!(
            path_box_directory(&sub.join("missing").to_string_lossy(), false),
            Err(sub.join("missing").to_string_lossy().to_string())
        );
        assert_eq!(path_box_directory("  ", false), Err(String::new()));
        assert_eq!(
            path_box_directory("matched.csv", true),
            Ok(PathBuf::from("."))
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}

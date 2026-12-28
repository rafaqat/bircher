//! Which app this build is.
//!
//! The release app has the meetings of the user. Each other build is "Bircher Dev": it has its own bundle
//! identifier, data folder and Keychain item, so a test of a new build cannot change those meetings. macOS
//! also keeps the permissions of the two apps apart. Both apps use the same folder for the model files
//! (`models::models_dir`): a model file is a download, not data of the user.

use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Identity {
    Release,
    Dev,
}

impl Identity {
    /// `identifier` in `tauri.conf.json`.
    const RELEASE_ID: &str = "app.bircher.notes";
    /// `identifier` in `tauri.dev.conf.json`.
    const DEV_ID: &str = "app.bircher.notes.dev";
    /// The bundle identifiers of the two apps. The sidecar has the same list (`CallerRule.appIdentifiers`).
    pub const BUNDLE_IDS: [&str; 2] = [Identity::RELEASE_ID, Identity::DEV_ID];

    /// `bundle_id` is the identifier that the build got from its configuration. A debug build is the dev app
    /// also with the identifier of the release app, because `tauri dev` and `cargo run` do not set another.
    pub fn of(bundle_id: &str, debug_build: bool) -> Result<Identity, String> {
        match bundle_id {
            Identity::RELEASE_ID if debug_build => Ok(Identity::Dev),
            Identity::RELEASE_ID => Ok(Identity::Release),
            Identity::DEV_ID => Ok(Identity::Dev),
            other => Err(format!(
                "this build has the identifier {other}, which is not an identifier of Bircher"
            )),
        }
    }

    /// The bundle identifier of the app. It is also the service of the Keychain item with the database key.
    pub fn bundle_id(self) -> &'static str {
        match self {
            Identity::Release => Identity::RELEASE_ID,
            Identity::Dev => Identity::DEV_ID,
        }
    }

    /// The name of the app, of its window and of its data folder.
    pub fn name(self) -> &'static str {
        match self {
            Identity::Release => "Bircher",
            Identity::Dev => "Bircher Dev",
        }
    }

    /// `given` (the value of `BIRCHER_DATA_DIR`), or `<home>/Library/Application Support/<name>`.
    pub fn data_dir(
        self,
        given: Option<OsString>,
        home: Option<OsString>,
    ) -> Result<PathBuf, String> {
        if let Some(dir) = given.filter(|dir| !dir.is_empty()) {
            return Ok(PathBuf::from(dir));
        }
        let home = home.ok_or("HOME is not set")?;
        Ok(PathBuf::from(home)
            .join("Library/Application Support")
            .join(self.name()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_release_build_with_the_release_identifier_is_the_release_app() {
        for (bundle_id, debug_build, expected) in [
            ("app.bircher.notes", false, Ok(Identity::Release)),
            ("app.bircher.notes", true, Ok(Identity::Dev)),
            ("app.bircher.notes.dev", false, Ok(Identity::Dev)),
            ("app.bircher.notes.dev", true, Ok(Identity::Dev)),
            (
                "com.example.other",
                false,
                Err("this build has the identifier com.example.other, which is not an identifier of Bircher"
                    .to_string()),
            ),
        ] {
            assert_eq!(
                Identity::of(bundle_id, debug_build),
                expected,
                "{bundle_id}, debug {debug_build}"
            );
        }
    }

    #[test]
    fn the_dev_app_has_its_own_data_folder_and_keychain_item() {
        let home = || Some(OsString::from("/Users/you"));
        assert_eq!(
            Identity::Release.data_dir(None, home()),
            Ok(PathBuf::from(
                "/Users/you/Library/Application Support/Bircher"
            ))
        );
        assert_eq!(
            Identity::Dev.data_dir(None, home()),
            Ok(PathBuf::from(
                "/Users/you/Library/Application Support/Bircher Dev"
            ))
        );
        assert_eq!(Identity::Release.bundle_id(), "app.bircher.notes");
        assert_eq!(Identity::Dev.bundle_id(), "app.bircher.notes.dev");

        // A test folder wins for both apps. An empty value is no value.
        let given = Some(OsString::from("/tmp/test-data"));
        assert_eq!(
            Identity::Dev.data_dir(given.clone(), home()),
            Ok(PathBuf::from("/tmp/test-data"))
        );
        assert_eq!(
            Identity::Release.data_dir(given, None),
            Ok(PathBuf::from("/tmp/test-data"))
        );
        assert_eq!(
            Identity::Dev.data_dir(Some(OsString::new()), home()),
            Ok(PathBuf::from(
                "/Users/you/Library/Application Support/Bircher Dev"
            ))
        );
        assert_eq!(
            Identity::Dev.data_dir(None, None),
            Err("HOME is not set".to_string())
        );
    }
}

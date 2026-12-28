//! The app runs only a sidecar with its own signature (docs/architecture.md, "Sidecar trust").
//!
//! The sidecar is a child of the app, so macOS lets it record with the app's permissions. A changed file in
//! the place of the sidecar would get the same permissions.

use std::path::Path;
use std::ptr;

use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURL;
use security_framework::os::macos::code_signing::{Flags, SecCode, SecRequirement, SecStaticCode};
use security_framework_sys::code_signing::SecCodeCheckValidity;

use crate::error::{Error, Result};

/// The code signing identifier of `bircher-capture`, from its embedded `Info.plist`.
const SIDECAR_IDENTIFIER: &str = "app.bircher.capture";
const SIGNING_INFORMATION: u32 = 1 << 1;
const ADHOC: i64 = 1 << 1;

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecCodeInfoTeamIdentifier: CFStringRef;
    static kSecCodeInfoFlags: CFStringRef;
    fn SecCodeCopySigningInformation(
        code: *const std::ffi::c_void,
        flags: u32,
        information: *mut CFDictionaryRef,
    ) -> i32;
}

fn refused(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Capture(format!("{what}: {e}"))
}

fn team_requirement(team: &str) -> Option<String> {
    let valid = !team.is_empty() && team.bytes().all(|b| b.is_ascii_alphanumeric());
    valid.then(|| format!("anchor apple generic and certificate leaf[subject.OU] = \"{team}\""))
}

/// The signature of the running app, as the kernel holds it. The app file can change while the app runs.
enum OwnSignature {
    AdHoc,
    Team(String),
}

fn own_signature() -> Result<OwnSignature> {
    let what = "cannot read the signature of the app";
    let me = SecCode::for_self(Flags::NONE).map_err(|e| refused(what, e))?;
    // SAFETY: `me` is a live SecCode. A null requirement checks only that the running code matches its file.
    let valid = unsafe { SecCodeCheckValidity(me.as_concrete_TypeRef(), 0, ptr::null_mut()) };
    if valid != 0 {
        return Err(refused(
            what,
            format!("the running app does not match its file (status {valid})"),
        ));
    }
    let mut information: CFDictionaryRef = ptr::null();
    // SAFETY: `me` is a live SecCode, and `information` receives a dictionary that this function owns.
    let status = unsafe {
        SecCodeCopySigningInformation(
            me.as_concrete_TypeRef().cast(),
            SIGNING_INFORMATION,
            &mut information,
        )
    };
    if status != 0 || information.is_null() {
        return Err(refused(what, format!("status {status}")));
    }
    // SAFETY: the create rule gives ownership of the non-null dictionary. The keys are constant CFStrings.
    let information: CFDictionary<CFString, CFType> =
        unsafe { CFDictionary::wrap_under_create_rule(information) };
    let (team_key, flags_key) = unsafe {
        (
            CFString::wrap_under_get_rule(kSecCodeInfoTeamIdentifier),
            CFString::wrap_under_get_rule(kSecCodeInfoFlags),
        )
    };
    let team = information
        .find(&team_key)
        .and_then(|team| team.downcast::<CFString>())
        .map(|team| team.to_string());
    let flags = information
        .find(&flags_key)
        .and_then(|flags| flags.downcast::<CFNumber>())
        .and_then(|flags| flags.to_i64());
    match (team, flags) {
        (Some(team), _) => Ok(OwnSignature::Team(team)),
        (None, Some(flags)) if flags & ADHOC != 0 => Ok(OwnSignature::AdHoc),
        (None, _) => Err(refused(what, "it names no team and is not ad hoc")),
    }
}

/// The code signing identifier that `scripts/build-app.sh` gives to the bundled `llama-server`.
pub const LLAMA_IDENTIFIER: &str = "app.bircher.llama-server";

/// What the file of a helper program must satisfy before the app runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarRequirement(String);

impl SidecarRequirement {
    /// For the capture sidecar. `None` only when the running app has an ad hoc signature (a development
    /// build, a build with no certificate). Then any sidecar runs.
    pub fn of_running_app() -> Result<Option<SidecarRequirement>> {
        Self::of_running_app_for(SIDECAR_IDENTIFIER)
    }

    /// For a helper program that the build signs with the app's team and `identifier`.
    pub fn of_running_app_for(identifier: &str) -> Result<Option<SidecarRequirement>> {
        match own_signature()? {
            OwnSignature::AdHoc => Ok(None),
            OwnSignature::Team(team) => team_requirement(&team)
                .map(|team| {
                    Some(SidecarRequirement(format!(
                        "identifier \"{identifier}\" and {team}"
                    )))
                })
                .ok_or_else(|| {
                    refused(
                        "the signature of the app names a team that is not valid",
                        team,
                    )
                }),
        }
    }

    #[cfg(test)]
    pub fn parse_for_test(text: &str) -> SidecarRequirement {
        SidecarRequirement(text.into())
    }

    /// Checks the whole file at `path` against its signature, and the signature against the requirement.
    pub fn check(&self, path: &Path) -> Result<()> {
        let what = format!(
            "the helper program `{}` does not have the signature of the app",
            path.display()
        );
        let url = CFURL::from_path(path, false).ok_or_else(|| refused(&what, "bad path"))?;
        let requirement: SecRequirement = self.0.parse().map_err(|e| refused(&what, e))?;
        SecStaticCode::from_path(&url, Flags::NONE)
            .and_then(|code| code.check_validity(Flags::NONE, &requirement))
            .map_err(|e| refused(&what, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_team_gives_a_requirement_and_other_text_gives_none() {
        assert_eq!(
            team_requirement("AB12CD34EF").as_deref(),
            Some("anchor apple generic and certificate leaf[subject.OU] = \"AB12CD34EF\"")
        );
        assert_eq!(team_requirement(""), None);
        assert_eq!(team_requirement("X\" or anchor apple or \""), None);
    }

    #[test]
    fn a_test_program_has_an_ad_hoc_signature_and_no_requirement() {
        assert_eq!(SidecarRequirement::of_running_app().unwrap(), None);
    }

    #[test]
    fn a_file_with_another_signature_fails_the_check() {
        let requirement = SidecarRequirement(format!(
            "identifier \"{SIDECAR_IDENTIFIER}\" and {}",
            team_requirement("AB12CD34EF").unwrap()
        ));
        let message = requirement
            .check(Path::new("/bin/ls"))
            .unwrap_err()
            .to_string();
        assert!(
            message.starts_with(
                "capture: the helper program `/bin/ls` does not have the signature of the app: "
            ),
            "{message}"
        );
        let dir = tempfile::tempdir().unwrap();
        let unsigned = dir.path().join("bircher-capture");
        std::fs::write(&unsigned, "#!/bin/sh\n").unwrap();
        assert!(requirement.check(&unsigned).is_err());
    }

    #[test]
    fn a_file_that_meets_the_requirement_passes_the_check() {
        let requirement = SidecarRequirement("identifier \"com.apple.ls\" and anchor apple".into());
        requirement.check(Path::new("/bin/ls")).unwrap();
    }
}

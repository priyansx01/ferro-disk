//! What points at a volume (L7). Before deleting, wiping or changing the
//! letter of a volume, Ferrodisk lists everything on the system that refers
//! to it, so the user sees "this will break" with a suggested fix instead
//! of finding out afterwards.
//!
//! Gathering the references is OS-specific (`ferrodisk-win::deps`); matching
//! them to a drive letter is here and tested.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    EnvVar,
    PathEntry,
    KnownFolder,
    Service,
    PageFile,
    Wsl,
    InstalledApp,
    Link,
}

/// Something on the system that refers to a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    pub kind: Kind,
    /// Where it was found, in plain words, such as "the TEMP variable".
    pub source: String,
    /// The path it refers to.
    pub path: String,
}

impl Reference {
    /// What will break, in plain words.
    pub fn consequence(&self) -> String {
        match self.kind {
            Kind::EnvVar => format!(
                "{} points to {}; programs that use it will fail.",
                self.source, self.path
            ),
            Kind::PathEntry => format!(
                "The PATH entry {} will stop working; commands from it won't be found.",
                self.path
            ),
            Kind::KnownFolder => format!(
                "{} is stored at {}; Windows will lose track of it.",
                self.source, self.path
            ),
            Kind::Service => format!(
                "The service {} runs from {} and won't start.",
                self.source, self.path
            ),
            Kind::PageFile => format!("Windows keeps a page file at {}.", self.path),
            Kind::Wsl => format!("The WSL distribution {} lives at {}.", self.source, self.path),
            Kind::InstalledApp => format!(
                "{} is installed at {} and will stop working.",
                self.source, self.path
            ),
            Kind::Link => format!("{} points to {} and will break.", self.source, self.path),
        }
    }

    /// A suggested fix.
    pub fn fix(&self) -> &'static str {
        match self.kind {
            Kind::EnvVar | Kind::PathEntry => "Change the variable to a folder on another drive first.",
            Kind::KnownFolder => "Move the folder in its Properties > Location tab first.",
            Kind::Service | Kind::InstalledApp => "Uninstall or move the program first.",
            Kind::PageFile => "Move the page file in System > Advanced > Performance first.",
            Kind::Wsl => "Export or move the distribution with `wsl --export` first.",
            Kind::Link => "Remove or re-create the link after the change.",
        }
    }
}

/// The drive letter a path is on, if it names one (`D:\x`, `\\?\D:\x`,
/// `"D:\x\y.exe" -k`, `%X%;D:\bin`).
pub fn letter_of(path: &str) -> Option<char> {
    let p = path.trim().trim_start_matches('"');
    let p = p
        .strip_prefix(r"\\?\")
        .or_else(|| p.strip_prefix(r"\??\"))
        .unwrap_or(p);
    let mut c = p.chars();
    let l = c.next()?;
    (l.is_ascii_alphabetic() && c.next() == Some(':')).then(|| l.to_ascii_uppercase())
}

/// References that point at drive `letter`.
pub fn affected(refs: &[Reference], letter: char) -> Vec<&Reference> {
    let letter = letter.to_ascii_uppercase();
    refs.iter()
        .filter(|r| letter_of(&r.path) == Some(letter))
        .collect()
}

/// Splits a PATH-style value into references.
pub fn path_entries(value: &str, source: &str) -> Vec<Reference> {
    value
        .split(';')
        .filter(|s| !s.trim().is_empty())
        .map(|s| Reference {
            kind: Kind::PathEntry,
            source: source.to_string(),
            path: s.trim().to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(kind: Kind, source: &str, path: &str) -> Reference {
        Reference {
            kind,
            source: source.into(),
            path: path.into(),
        }
    }

    #[test]
    fn letters_in_many_forms() {
        assert_eq!(letter_of(r"D:\Downloads"), Some('D'));
        assert_eq!(letter_of(r"\\?\e:\x"), Some('E'));
        assert_eq!(letter_of(r"\??\F:\pagefile.sys"), Some('F'));
        assert_eq!(
            letter_of(r#""G:\Program Files\pg\bin\postgres.exe" -D x"#),
            Some('G')
        );
        assert_eq!(letter_of(r"%SystemRoot%\system32"), None);
        assert_eq!(letter_of(r"\\server\share"), None);
        assert_eq!(letter_of(""), None);
    }

    #[test]
    fn dependency_scan_finds_known_folder() {
        let refs = vec![
            r(Kind::KnownFolder, "Downloads", r"D:\Downloads"),
            r(Kind::KnownFolder, "Documents", r"C:\Users\me\Documents"),
        ];
        let hit = affected(&refs, 'd');
        assert_eq!(hit.len(), 1);
        assert!(hit[0].consequence().contains("Downloads"));
        assert!(hit[0].fix().contains("Location"));
    }

    #[test]
    fn dependency_scan_finds_service() {
        let refs = vec![r(
            Kind::Service,
            "postgresql-x64-16",
            r#""D:\PostgreSQL\bin\pg_ctl.exe" runservice"#,
        )];
        assert_eq!(affected(&refs, 'D').len(), 1);
        assert!(affected(&refs, 'E').is_empty());
    }

    #[test]
    fn dependency_scan_finds_path_entry() {
        let refs = path_entries(
            r"C:\Windows;D:\tools\bin;;%USERPROFILE%\bin;d:\go\bin",
            "the system PATH",
        );
        let hit = affected(&refs, 'D');
        assert_eq!(hit.len(), 2);
        assert!(hit.iter().all(|h| h.kind == Kind::PathEntry));
    }

    #[test]
    fn dependency_scan_finds_junction() {
        let refs = vec![r(Kind::Link, r"C:\Users\me\Games (junction)", r"\??\E:\Games")];
        assert_eq!(affected(&refs, 'E').len(), 1);
    }
}

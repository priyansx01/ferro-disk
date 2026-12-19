//! Building WinPE media with the agent on it (USB stick or ISO).
//!
//! Ferrodisk doesn't ship WinPE: it uses the Windows ADK and its WinPE
//! add-on if they are installed, and says what to install if not. These
//! are the steps, as programs and arguments, run in order from the ADK's
//! "Deployment and Imaging Tools" environment.

use std::path::Path;

/// Where the ADK's WinPE tools live under the Kits root.
pub fn winpe_dir(kits_root: &Path) -> std::path::PathBuf {
    kits_root.join(r"Assessment and Deployment Kit\Windows Preinstallation Environment")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Iso(String),
    /// A USB drive letter. MakeWinPEMedia formats it: everything on it is
    /// lost, so the app asks first.
    Usb(char),
}

/// The steps: make a working copy of WinPE, mount its boot image, add the
/// agent and a start script, unmount (keeping the change), and write the
/// media.
pub fn steps(work: &str, agent_exe: &str, target: &Target) -> Vec<(String, Vec<String>)> {
    let s = |v: &str| v.to_string();
    let mount = format!(r"{work}\mount");
    let wim = format!(r"{work}\media\sources\boot.wim");
    vec![
        (s("copype.cmd"), vec![s("amd64"), s(work)]),
        (
            s("dism"),
            vec![
                s("/Mount-Image"),
                format!("/ImageFile:{wim}"),
                s("/Index:1"),
                format!("/MountDir:{mount}"),
            ],
        ),
        (
            s("xcopy"),
            vec![s(agent_exe), format!(r"{mount}\Windows\System32\"), s("/y")],
        ),
        (
            s("cmd"),
            vec![
                s("/c"),
                format!(
                    r#"echo ferrodisk-agent.exe --job X:\ferrodisk\job.fdjob --journal X:\ferrodisk\journal.fdj --result X:\ferrodisk\result.json>> "{mount}\Windows\System32\startnet.cmd""#
                ),
            ],
        ),
        (
            s("dism"),
            vec![s("/Unmount-Image"), format!("/MountDir:{mount}"), s("/Commit")],
        ),
        (
            s("MakeWinPEMedia.cmd"),
            match target {
                Target::Iso(p) => vec![s("/ISO"), s(work), s(p)],
                Target::Usb(c) => vec![s("/UFD"), s(work), format!("{c}:")],
            },
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_end_with_the_media_and_commit_the_image() {
        let st = steps(
            r"C:\fd\pe",
            r"C:\fd\ferrodisk-agent.exe",
            &Target::Iso(r"C:\fd\pe.iso".into()),
        );
        assert_eq!(st[0].0, "copype.cmd");
        assert!(
            st.iter()
                .any(|(p, a)| p == "dism" && a.iter().any(|x| x == "/Commit"))
        );
        assert_eq!(st.last().unwrap().1[0], "/ISO");
        let usb = steps(r"C:\fd\pe", "a.exe", &Target::Usb('F'));
        assert_eq!(usb.last().unwrap().1, ["/UFD", r"C:\fd\pe", "F:"]);
    }
}

//! `bcdedit` commands that start the PreOS agent once and then come back
//! to Windows (L13 needs the agent to report, not leave the PC in WinPE).
//!
//! WinPE boots from `boot.wim` in a RAM disk. The entry is created once,
//! then `bootsequence` makes the boot manager pick it for the next start
//! only; after that start the normal default (Windows) is used again, so a
//! failed agent can't trap the PC in WinPE.

/// Arguments for each `bcdedit` call, in order. `{ramdisk}` and `{agent}`
/// stand for the GUIDs the `/create` calls print; the caller substitutes
/// them. `wim_dir` is the volume and folder holding `boot.wim` and
/// `boot.sdi`, such as `C:\ProgramData\Ferrodisk\preos`.
pub fn one_time_boot(volume: char, dir: &str, uefi: bool) -> Vec<Vec<String>> {
    let s = |v: &str| v.to_string();
    let dev = format!("ramdisk=[{volume}:]{dir}\\boot.wim,{{ramdisk}}");
    let loader = if uefi {
        r"\windows\system32\boot\winload.efi"
    } else {
        r"\windows\system32\boot\winload.exe"
    };
    vec![
        vec![
            s("/create"),
            s("{ramdisk}"),
            s("/d"),
            s("Ferrodisk PreOS RAM disk"),
            s("/device"),
        ],
        vec![
            s("/set"),
            s("{ramdisk}"),
            s("ramdisksdidevice"),
            format!("partition={volume}:"),
        ],
        vec![
            s("/set"),
            s("{ramdisk}"),
            s("ramdisksdipath"),
            format!("{dir}\\boot.sdi"),
        ],
        vec![
            s("/create"),
            s("/d"),
            s("Ferrodisk PreOS"),
            s("/application"),
            s("osloader"),
        ],
        vec![s("/set"), s("{agent}"), s("device"), dev.clone()],
        vec![s("/set"), s("{agent}"), s("osdevice"), dev],
        vec![s("/set"), s("{agent}"), s("path"), s(loader)],
        vec![s("/set"), s("{agent}"), s("systemroot"), s(r"\windows")],
        vec![s("/set"), s("{agent}"), s("winpe"), s("yes")],
        vec![s("/set"), s("{agent}"), s("detecthal"), s("yes")],
        // Next start only; Windows stays the default.
        vec![s("/bootsequence"), s("{agent}")],
    ]
}

/// Arguments to remove the agent's entries again after the job.
pub fn remove(agent: &str, ramdisk: &str) -> Vec<Vec<String>> {
    vec![
        vec!["/delete".into(), agent.into(), "/cleanup".into()],
        vec!["/delete".into(), ramdisk.into()],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_time_boot_never_changes_the_default() {
        let cmds = one_time_boot('C', r"\ProgramData\Ferrodisk\preos", true);
        assert!(
            cmds.iter()
                .all(|c| c[0] != "/default" && !c.iter().any(|a| a == "{default}"))
        );
        assert_eq!(cmds.last().unwrap(), &["/bootsequence", "{agent}"]);
        assert!(cmds.iter().any(|c| c.iter().any(|a| a.ends_with("winload.efi"))));
        assert!(
            one_time_boot('C', r"\x", false)
                .iter()
                .any(|c| c.iter().any(|a| a.ends_with("winload.exe")))
        );
    }
}

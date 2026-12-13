// policy.rs

// ---------------------------------------------------------------
// LIST 1: AUTOMATION AGENT LAUNCH POLICY
// ---------------------------------------------------------------

/// NEVER launchable by the agent, regardless of confirmation.
pub const BLOCKED_EXECUTABLES: &[&str] = &[
    // script hosts
    "wscript.exe",
    "cscript.exe",
    "mshta.exe",
    // proxy-execution tools
    "rundll32.exe",
    "regsvr32.exe",
    "msiexec.exe",
    "cmstp.exe",
    "odbcconf.exe",
    "installutil.exe",
    "regasm.exe",
    "regsvcs.exe",
    "ieexec.exe",
    "forfiles.exe",
    "pcalua.exe",
    // download and transfer
    "certutil.exe",
    "bitsadmin.exe",
    "ftp.exe",
    "tftp.exe",
    // registry, policy, management consoles
    "regedit.exe",
    "reg.exe",
    "mmc.exe",
    "gpedit.msc",
    "secpol.msc",
    "lusrmgr.msc",
    "services.msc",
    "taskschd.msc",
    // services and scheduling
    "sc.exe",
    "schtasks.exe",
    "at.exe",
    // process and account control
    "taskkill.exe",
    "net.exe",
    "net1.exe",
    "runas.exe",
    "wmic.exe",
    // disk, backup and boot
    "diskpart.exe",
    "format.com",
    "cipher.exe",
    "vssadmin.exe",
    "bcdedit.exe",
    "wbadmin.exe",
    "dism.exe",
    // permissions
    "takeown.exe",
    "icacls.exe",
    "cacls.exe",
    // network configuration
    "netsh.exe",
    "route.exe",
    // remote access
    "mstsc.exe",
    "psexec.exe",
    "psexec64.exe",
    "telnet.exe",
    // logging and system config
    "msconfig.exe",
    "eventvwr.exe",
    "wevtutil.exe",
    // injection and dumping
    "mavinject.exe",
    "windbg.exe",
    "procdump.exe",
];

/// Launchable only after a separate confirmation dialog for that launch.
/// Always started with NO arguments and a fixed working directory.
pub const CONFIRM_EXECUTABLES: &[&str] = &[
    // terminals and shells
    "cmd.exe",
    "wt.exe",
    "powershell.exe",
    "pwsh.exe",
    "powershell_ise.exe",
    "wsl.exe",
    "bash.exe",
    // developer tools that are also commonly abused
    "ssh.exe",
    "curl.exe",
    "msbuild.exe",
    "windowsterminal.exe",
];

#[derive(PartialEq, Debug)]
pub enum Tier {
    Allowed,
    ConfirmEachTime,
    Never,
}

pub fn tier_for(exe_name: &str) -> Tier {
    let name = exe_name.to_ascii_lowercase();
    if BLOCKED_EXECUTABLES.contains(&name.as_str()) {
        Tier::Never
    } else if CONFIRM_EXECUTABLES.contains(&name.as_str()) {
        Tier::ConfirmEachTime
    } else {
        Tier::Allowed
    }
}

// ---------------------------------------------------------------
// LIST 2: MONITORING TITLE-REDACTION LIST
// Usage time is still recorded, but window_title is stored as None
// and `redacted` is set to true.
// ---------------------------------------------------------------

pub const REDACTED_TITLE_EXECUTABLES: &[&str] = &[
    // terminals (titles often contain paths, usernames and commands)
    "cmd.exe",
    "windowsterminal.exe",
    "powershell.exe",
    "pwsh.exe",
    "powershell_ise.exe",
    "wsl.exe",
    "bash.exe",
    "conhost.exe",
    "openconsole.exe",
    // password managers and authenticators
    "1password.exe",
    "bitwarden.exe",
    "keepass.exe",
    "keepassxc.exe",
    "dashlane.exe",
    "nordpass.exe",
    "authy desktop.exe",
    // system security prompts
    "consent.exe",
    "logonui.exe",
    "credentialuibroker.exe",
    // messaging (titles show contact and chat names)
    "whatsapp.exe",
    "telegram.exe",
    "signal.exe",
    "discord.exe",
    "slack.exe",
    "ms-teams.exe",
    "teams.exe",
    // email (titles show subject lines)
    "outlook.exe",
    "olk.exe",
    "thunderbird.exe",
    // remote sessions
    "mstsc.exe",
    "anydesk.exe",
    "teamviewer.exe",
];

pub fn is_title_redacted(exe_name: &str) -> bool {
    let name = exe_name.to_ascii_lowercase();
    REDACTED_TITLE_EXECUTABLES.contains(&name.as_str())
}

pub fn is_execution_enabled(exe_path: &str) -> Tier {
    let name = std::path::Path::new(exe_path)
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if BLOCKED_EXECUTABLES.contains(&name.as_str()) {
        return Tier::Never;
    } else if CONFIRM_EXECUTABLES.contains(&name.as_str()) {
        return Tier::ConfirmEachTime;
    } else {
        return Tier::Allowed;
    }
}

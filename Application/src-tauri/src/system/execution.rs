//execute shell commands
use crate::storage::policy::{is_execution_enabled, Tier};
use crate::system::notification::create_notification;
use tauri_plugin_shell::ShellExt;

// Opens desktop apps and Store apps. The path arrives in LAUNCH_PATH,
// so it is never parsed as PowerShell code.
const LAUNCH_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$path = $env:LAUNCH_PATH

if ($path -match '\\WindowsApps\\([^\\_]+)_[^\\]*_([^\\_]+)\\(.+)$') {
    $family = $Matches[1] + '_' + $Matches[2]
    $relative = $Matches[3]

    $package = Get-AppxPackage | Where-Object PackageFamilyName -eq $family | Select-Object -First 1
    if (-not $package) { throw ('Package not installed: ' + $family) }

    $apps = @((Get-AppxPackageManifest $package).Package.Applications.Application)
    $app = $apps | Where-Object Executable -eq $relative | Select-Object -First 1
    if (-not $app -and $apps.Count -eq 1) { $app = $apps[0] }
    if (-not $app) { throw ('No launchable entry for ' + $relative) }

    Start-Process ('shell:AppsFolder\' + $family + '!' + $app.Id)
} else {
    Start-Process -FilePath $path
}
"#;

async fn open_app(app: &tauri::AppHandle, path: &str) -> Result<(), String> {
    let out = app
        .shell()
        .command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", LAUNCH_SCRIPT])
        .env("LAUNCH_PATH", path)
        .output()
        .await
        .map_err(|e| format!("Launch error: {}", e))?;

    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "Launch error (code {:?}): {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

pub async fn execute(
    app: &tauri::AppHandle,
    program: &str,
    arguments: Vec<String>,
    reply: bool,
) -> Result<String, String> {
    if !arguments.is_empty() {
        return Err("Denied: arguments not supported yet".to_string());
    }

    // Just open the app
    if !reply {
        open_app(app, program).await?;
        return Ok(String::new());
    }

    // Wait for the program to finish and return what it printed
    let out = app
        .shell()
        .command(program)
        .output()
        .await
        .map_err(|e| format!("Shell command error: {}", e))?;

    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "Command failed (code {:?}): {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

pub async fn execute_relay(
    handle: tauri::AppHandle,
    wanted_program: &str,
    arguments: Vec<String>,
    reply: bool,
) -> Result<String, String> {
    if !arguments.is_empty() {
        return Err("Arguments are not supported yet".to_string());
    }

    match is_execution_enabled(wanted_program) {
        Tier::Allowed => {}
        Tier::ConfirmEachTime => {
            let program = wanted_program.to_string();
            let button = tauri::async_runtime::spawn_blocking(move || {
                create_notification(
                    "confirm",
                    "Open this app?",
                    &program,
                    std::time::Duration::from_secs(60),
                )
                    .and_then(|response| response.button_id)
            })
            .await
            .map_err(|e| format!("Confirmation prompt failed: {e}"))?
            .ok_or("No response to the confirmation prompt")?;

            if button != "Yes" {
                return Err("You denied execution".to_string());
            }
        }
        _ => return Err("Execution denied by policy".to_string()),
    }

    execute(&handle, wanted_program, arguments, reply).await
}
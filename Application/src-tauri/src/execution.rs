//execute shell commands
use tauri_plugin_shell::ShellExt;
use crate::policy::{is_execution_enabled, Tier};


pub async fn execute(
    app: &tauri::AppHandle,
    program: &str,
    arguments: Vec<String>,
    reply: bool,
) -> Result<String, String> {
    let shell = app.shell();

    let output = shell.command(program).args(arguments).output().await;

    if reply {
        match output {
            Ok(out) => {
                if out.status.success() {
                    return Ok(String::from_utf8(out.stdout)
                        .unwrap_or_else(|_| "execute_failure: invalid utf8".to_string()));
                } else {
                    return Err(String::from_utf8(out.stderr).unwrap_or_else(|_| "N/A".to_string()));
                }
            }
            Err(e) => {
                return Err(format!("Shell command error: {}", e));
            }
        }
    }

    Ok(String::new())
}

pub fn execute_relay(
    handle: tauri::AppHandle,
    wanted_program: &str,
    arguments: Vec<String>,
    reply: bool,
) -> String {
    let can_be_executed = is_execution_enabled(wanted_program);
    let output;
    if can_be_executed == Tier::Allowed
    {
        output =
        tauri::async_runtime::block_on(async { execute(&handle, wanted_program, arguments, reply).await });
    }
    else if can_be_executed == Tier::ConfirmEachTime
    {
        // confirmation block
        output = Ok(String::from("TODO"));
    }
    else
    {
        output = Ok(String::from("Denied"));
    }

    output.unwrap_or_else(|e| e)
}
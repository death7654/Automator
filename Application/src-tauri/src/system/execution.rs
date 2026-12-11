//execute shell commands
use crate::storage::policy::{Tier, is_execution_enabled};
use tauri_plugin_shell::ShellExt;

pub async fn execute(
    app: &tauri::AppHandle,
    program: &str,
    arguments: Vec<String>,
    reply: bool,
) -> Result<String, String> {
    let shell = app.shell();
    let command = shell.command(program).args(arguments);

    // Fire-and-forget: start the program and return right away
    if !reply {
        let (mut rx, _child) = command
            .spawn()
            .map_err(|e| format!("Shell command error: {}", e))?;

        tauri::async_runtime::spawn(async move { while rx.recv().await.is_some() {} });

        return Ok(String::new());
    }

    // Wait for the program to finish and return what it printed
    match command.output().await {
        Ok(out) => {
            if out.status.success() {
                Ok(String::from_utf8(out.stdout)
                    .unwrap_or_else(|_| "execute_failure: invalid utf8".to_string()))
            } else {
                Err(String::from_utf8(out.stderr).unwrap_or_else(|_| "N/A".to_string()))
            }
        }
        Err(e) => Err(format!("Shell command error: {}", e)),
    }
}

pub fn execute_relay(
    handle: tauri::AppHandle,
    wanted_program: &str,
    arguments: Vec<String>,
    reply: bool,
) -> String {
    let can_be_executed = is_execution_enabled(wanted_program);
    let output;
    if can_be_executed == Tier::Allowed {
        output = tauri::async_runtime::block_on(async {
            execute(&handle, wanted_program, arguments, reply).await
        });
    } else if can_be_executed == Tier::ConfirmEachTime {
        // confirmation block
        output = Ok(String::from("TODO"));
    } else {
        output = Ok(String::from("Denied"));
    }

    output.unwrap_or_else(|e| e)
}

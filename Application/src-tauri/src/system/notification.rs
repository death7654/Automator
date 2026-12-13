use std::sync::mpsc;
use std::time::Duration;
use win32_notif::{
    NotificationActivatedEventHandler, NotificationBuilder,
    handler::ToastActivatedArgs,
    notification::{
        actions::ActionButton,
        visual::{Text, text::HintStyle},
    },
    notifier::ToastsNotifier,
};

pub fn create_notification(text: &str, body: &str) -> Option<ToastActivatedArgs> {
    let (tx, rx) = mpsc::channel();
    let notifier = ToastsNotifier::new(Some("com.robin.automator")).ok()?;

    let notif = NotificationBuilder::new()
        .visual(
            Text::create(0, text)
                .with_align_center(true)
                .with_style(HintStyle::Title),
        )
        .visual(
            Text::create_binded(1, "desc")
                .with_align_center(true)
                .with_style(HintStyle::Body),
        )
        .value("desc", body)
        .action(ActionButton::create("Yes"))
        .action(ActionButton::create("No"))
        .on_activated(NotificationActivatedEventHandler::new(move |_notif, data| {
            if let Some(args) = data {
                let _ = tx.send(args.clone());
            }
            Ok(())
        }))
        .build(0, &notifier, "01", "readme")
        .ok()?;

    notif.show().ok()?;

    // Blocks until the user clicks an action/toast, or times out if dismissed/ignored.
    rx.recv_timeout(Duration::from_secs(60)).ok()
}
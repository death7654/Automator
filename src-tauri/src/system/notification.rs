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

const APP_ID: &str = "com.robin.automator";
const GROUP: &str = "readme";

/// Shows a Yes/No notification and waits up to `wait` for a button. It stays in the
/// notification centre, with working buttons, for that long and is then removed.
pub fn create_notification(
    tag: &str,
    text: &str,
    body: &str,
    wait: Duration,
) -> Option<ToastActivatedArgs> {
    let (tx, rx) = mpsc::channel();
    let notifier = ToastsNotifier::new(Some(APP_ID)).ok()?;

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
        .with_expiry(wait)
        .action(ActionButton::create("Yes"))
        .action(ActionButton::create("No"))
        .on_activated(NotificationActivatedEventHandler::new(move |_notif, data| {
            if let Some(args) = data {
                let _ = tx.send(args.clone());
            }
            Ok(())
        }))
        .build(0, &notifier, tag, GROUP)
        .ok()?;

    notif.show().ok()?;

    // `notif` must stay alive while we wait, or clicks in the notification centre are lost.
    let answer = rx.recv_timeout(wait).ok();
    if answer.is_none() {
        // nothing is listening after this, so don't leave dead buttons behind
        if let Ok(history) = notifier.manager() {
            let _ = history.remove_notification(tag, GROUP, APP_ID);
        }
    }
    answer
}

/// A plain notification with no buttons that does not wait for a reply.
pub fn show_info(text: &str, body: &str) {
    let Ok(notifier) = ToastsNotifier::new(Some("com.robin.automator")) else {
        return;
    };
    let built = NotificationBuilder::new()
        .visual(Text::create(0, text).with_style(HintStyle::Title))
        .visual(Text::create_binded(1, "desc").with_style(HintStyle::Body))
        .value("desc", body)
        .build(0, &notifier, "02", "readme");
    if let Ok(n) = built {
        let _ = n.show();
    }
}

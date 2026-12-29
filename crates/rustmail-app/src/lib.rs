//! RustMail: Tauri-оболочка. Знает про окна и IPC, вся почтовая логика — в `rustmail-core`.

mod commands;
mod gmail;
mod notifications;
mod oauth;
mod setup;
mod sync_router;

use tauri::Manager;

pub fn run() {
    setup::init_tracing();

    let mut context = tauri::generate_context!();
    if setup::diagnostic_profile_enabled() {
        // Диагностическое окно создаётся ниже с отдельным каталогом WebView2.
        context.config_mut().app.windows.clear();
    }

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            commands::drafts::attach_draft_file,
            commands::drafts::remove_draft_attachment,
            commands::drafts::list_draft_attachments,
            commands::accounts::list_accounts,
            commands::accounts::verify_imap_account,
            commands::accounts::add_imap_account,
            commands::accounts::refresh_account_mailboxes,
            commands::accounts::delete_account,
            commands::mail_send::set_smtp_settings,
            commands::mail_send::verify_smtp_settings,
            commands::mail_send::send_message,
            commands::drafts::list_drafts,
            commands::drafts::get_draft,
            commands::drafts::save_draft,
            commands::drafts::sync_draft,
            commands::drafts::recover_draft_sync,
            commands::drafts::resolve_draft_append,
            commands::drafts::resolve_draft_delete,
            commands::drafts::delete_draft,
            commands::drafts::resolve_draft_send,
            commands::app::app_info,
            commands::settings::get_app_settings,
            commands::settings::set_app_settings,
            commands::settings::send_test_notification,
            commands::oauth::get_google_oauth_config,
            commands::oauth::start_google_login,
            commands::oauth::start_google_gmail_consent,
            commands::oauth::start_google_gmail_write_consent,
            commands::gmail::sync_gmail_account,
            commands::gmail::refresh_gmail_labels,
            commands::oauth::cancel_google_login,
            commands::demo::mailbox_snapshot,
            commands::messages::list_messages,
            commands::messages::count_messages,
            commands::messages::sync_mailbox,
            commands::messages::sync_account,
            commands::messages::mark_message_seen,
            commands::messages::mark_message_unread,
            commands::messages::mark_messages_seen,
            commands::messages::mark_messages_unread,
            commands::messages::mark_mailbox_seen,
            commands::messages::move_messages,
            commands::messages::move_mailbox_messages,
            commands::messages::restore_from_trash,
            commands::messages::delete_forever,
            commands::messages::message_body,
            commands::messages::load_remote_images,
            commands::newsletter::newsletter_one_click,
            commands::newsletter::newsletter_open_mailto,
            commands::newsletter::newsletter_messages,
            commands::newsletter::block_sender,
            commands::newsletter::unblock_sender,
            commands::newsletter::list_blocked_senders,
            commands::save_dialog::save_attachment,
            commands::save_dialog::pick_attachment_files,
            commands::link::open_link,
            commands::link::split_text_links,
            commands::spike::link_spike_fixture,
        ])
        .setup(|app| {
            if let Some(profile) = setup::smtp_test_profile_dir()? {
                tauri::WebviewWindowBuilder::new(
                    app,
                    "main",
                    tauri::WebviewUrl::App("index.html".into()),
                )
                .title(
                    if option_env!("RUSTMAIL_DRAFT_RECOVERY_PROFILE_DIR").is_some() {
                        "RustMail — DRAFT RECOVERY TEST PROFILE"
                    } else {
                        "RustMail — SMTP TEST PROFILE"
                    },
                )
                .inner_size(1280.0, 820.0)
                .min_inner_size(960.0, 600.0)
                .center()
                .data_directory(profile.join("webview2"))
                .build()?;
            }
            setup::on_setup(app)?;
            Ok(())
        })
        .build(context)
        .expect("не удалось запустить RustMail")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                // Сигнал остановки фоновому циклу: он завершится сам, без
                // блокировки выхода приложения.
                if let Some(state) = app_handle.try_state::<setup::StorageState>() {
                    state.background_sync.request_shutdown();
                    state.idle_watcher.request_shutdown();
                }
            }
        });
}

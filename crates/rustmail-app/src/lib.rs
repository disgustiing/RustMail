//! RustMail: Tauri-оболочка. Знает про окна и IPC, вся почтовая логика — в `rustmail-core`.

mod commands;
mod notifications;
mod setup;

use tauri::Manager;

pub fn run() {
    setup::init_tracing();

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
            commands::drafts::delete_draft,
            commands::app::app_info,
            commands::settings::get_app_settings,
            commands::settings::set_app_settings,
            commands::settings::send_test_notification,
            commands::demo::mailbox_snapshot,
            commands::messages::list_messages,
            commands::messages::count_messages,
            commands::messages::sync_mailbox,
            commands::messages::sync_account,
            commands::messages::mark_message_seen,
            commands::messages::mark_messages_seen,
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
            setup::on_setup(app)?;
            Ok(())
        })
        .build(tauri::generate_context!())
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

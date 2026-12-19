//! Точка входа Tauri-приложения. Вся логика — в библиотеке, чтобы её можно было
//! линковать как rlib (тесты, мобильные таргеты) без второго `main`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    rustmail_app_lib::run();
}

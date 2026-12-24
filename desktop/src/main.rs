mod startup;

use tauri::{
    WebviewUrl, WebviewWindowBuilder,
    webview::{NewWindowResponse, PageLoadEvent},
};

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("AInteractive")
                .inner_size(1500.0, 920.0)
                .min_inner_size(820.0, 600.0)
                .prevent_overflow()
                .center()
                .on_new_window(|_, _| NewWindowResponse::Deny)
                .on_page_load(|window, page| {
                    let mut local = page.url().clone();
                    if local.scheme() != "tauri"
                        || local.fragment().is_some()
                        || !matches!(page.event(), PageLoadEvent::Finished)
                    {
                        return;
                    }
                    std::thread::spawn(move || {
                        let boot = "http://localhost:4310/__ainteractive_boot".parse().unwrap();
                        if let Ok(cookies) = window.cookies_for_url(boot)
                            && let Some(pref) =
                                cookies.iter().find(|c| c.name() == "ainteractive.language")
                            && matches!(pref.value(), "ko" | "ja" | "zh-CN" | "es")
                        {
                            let _ = window.eval(format!("setLanguage('{}')", pref.value()));
                        }
                        let url = startup::workspace().unwrap_or_else(|stage| {
                            local.set_fragment(Some(stage));
                            local
                        });
                        if let Err(error) = window.navigate(url) {
                            eprintln!("AInteractive 연결 실패: {error}");
                        }
                    });
                })
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("AInteractive 실행 실패");
}

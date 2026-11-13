//! The words of the process menu: entries, confirmations and banner lines in Czech and English (Mac
//! 0.16/0.17 `ProcessMenu.swift`, Task Manager's terms on Windows). The page renders them as they come
//! (a generic menu, dialog and panel); every decision and action is `crate::process`.
//!
//! Entry: `{id, label, enabled, confirm?}`, `{sep: true}`, `{note}` or `{label, sub: [{label, copy}]}`.
//! Dialog: `{title, text, buttons: [{id, label, danger?}]}` (`cancel` closes it).
//! A run returns `{notice?, ask?, recheck?: {ms, id}}`.

use crate::process;
use crate::AppState;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

struct Words {
    en: bool,
}

impl Words {
    fn s(&self, cs: &str, en: &str) -> String {
        if self.en {
            en.into()
        } else {
            cs.into()
        }
    }
}

fn button(id: &str, label: String, danger: bool) -> Value {
    json!({"id": id, "label": label, "danger": danger})
}

fn dialog(title: String, text: String, buttons: Vec<Value>) -> Value {
    json!({"title": title, "text": text, "buttons": buttons})
}

fn entry(id: &str, label: String, enabled: bool, confirm: Option<Value>) -> Value {
    json!({"id": id, "label": label, "enabled": enabled, "confirm": confirm})
}

fn note(text: String) -> Value {
    json!({"note": text})
}

/// The menu for a row of the shown host.
#[tauri::command]
pub async fn process_menu_spec(
    app: AppHandle,
    pid: i64,
    birth: String,
    name: String,
    kind: Option<String>,
    focused: bool,
) -> Value {
    let w = Words {
        en: app.state::<AppState>().en(),
    };
    let facts = process::process_menu(app.clone(), pid, birth, name.clone(), kind).await;
    let local = facts["local"].as_bool().unwrap_or(true);
    let host = facts["host"].as_str().unwrap_or("").to_string();
    let mut title = format!("{name} · PID {pid}");
    if !local {
        title += &format!(" · {host}");
    }
    let mut items = vec![
        entry("details", w.s("Podrobnosti…", "Show Details…"), true, None),
        entry(
            "highlight",
            if focused {
                w.s("Zobrazit všechny procesy", "Show All Processes")
            } else {
                w.s("Zvýraznit proces", "Highlight Process")
            },
            true,
            None,
        ),
    ];
    let alive = facts["alive"].as_bool().unwrap_or(false);
    let path = facts["path"].as_str().map(str::to_string);
    let command = facts["commandLine"].as_str().map(str::to_string);
    if local && alive {
        let mut extra = vec![];
        if facts["hasWindow"].as_bool() == Some(true) {
            extra.push(entry(
                "front",
                w.s("Přenést do popředí", "Bring to Front"),
                true,
                None,
            ));
        }
        if path.is_some() {
            extra.push(entry(
                "reveal",
                w.s("Otevřít umístění souboru", "Open File Location"),
                true,
                None,
            ));
        }
        if !extra.is_empty() {
            items.push(json!({"sep": true}));
            items.extend(extra);
        }
    }
    let mut copy = vec![
        json!({"label": w.s("Název", "Name"), "copy": name}),
        json!({"label": "PID", "copy": pid.to_string()}),
    ];
    if let Some(p) = &path {
        copy.push(json!({"label": w.s("Cestu", "Path"), "copy": p}));
    }
    if let Some(c) = command.as_ref().filter(|c| !c.is_empty()) {
        copy.push(json!({"label": w.s("Příkazový řádek", "Command Line"), "copy": c}));
    }
    items.push(json!({"label": w.s("Kopírovat", "Copy"), "sub": copy}));
    items.push(json!({"sep": true}));
    let who = format!("„{name}“ (PID {pid})");
    let who_en = format!("“{name}” (PID {pid})");
    if !local {
        items.extend(remote_entries(&w, &facts, &host, &who, &who_en));
        return json!({"title": title, "items": items});
    }
    if facts["unsupported"].as_bool() == Some(true) {
        items.push(note(w.s(
            "Simulátor: procesy tu nejde ukončit",
            "Simulator: processes cannot be ended here",
        )));
        return json!({"title": title, "items": items});
    }
    if !alive {
        let why = match facts["refusal"].as_str() {
            Some("notAProcess") => w.s("Není to proces", "Not a process"),
            Some("unverified") => w.s(
                "Čas startu není známý — PID nelze ověřit",
                "Start time unknown — the PID cannot be verified",
            ),
            _ => w.s("Proces už neběží", "The process is no longer running"),
        };
        items.push(note(why));
        return json!({"title": title, "items": items});
    }
    let refusal = facts["refusal"].as_str().map(str::to_string);
    let allowed = refusal.is_none();
    let has_window = facts["hasWindow"].as_bool() == Some(true);
    let force_button = button("forceQuit", w.s("Vynutit ukončení", "Force End"), true);
    let cancel = button("cancel", w.s("Zrušit", "Cancel"), false);
    let quit_confirm = if has_window {
        dialog(
            w.s(&format!("Ukončit úlohu {who}?"), &format!("End task {who_en}?")),
            w.s(
                "Aplikace dostane pokyn zavřít svá okna, stejně jako Ukončit úlohu ve Správci úloh, a může se zeptat na uložení dokumentů. Vynutit ukončení ji zavře hned, neuložené změny se ztratí.",
                "The app is asked to close its windows, as End task in Task Manager does, and may ask to save documents. Force End ends it at once; unsaved changes are lost.",
            ),
            vec![
                button("quit", w.s("Ukončit úlohu", "End Task"), false),
                force_button.clone(),
                cancel.clone(),
            ],
        )
    } else {
        dialog(
            w.s(&format!("Ukončit úlohu {who}?"), &format!("End task {who_en}?")),
            w.s(
                &format!("{who} nemá okno, které by šlo zavřít, takže ho Ukončit úlohu nepožádá. Vynutit ukončení ho ukončí hned, neuložené změny se ztratí."),
                &format!("{who_en} has no window to close, so End task cannot ask it. Force End ends it at once; unsaved changes are lost."),
            ),
            vec![force_button.clone(), cancel.clone()],
        )
    };
    let force_confirm = dialog(
        w.s(
            &format!("Vynutit ukončení {who}?"),
            &format!("Force end {who_en}?"),
        ),
        w.s(
            "Proces skončí okamžitě. Neuložené změny se ztratí.",
            "The process ends at once. Unsaved changes are lost.",
        ),
        vec![force_button, cancel.clone()],
    );
    items.push(entry(
        "quit",
        w.s("Ukončit úlohu…", "End Task…"),
        allowed,
        Some(quit_confirm),
    ));
    items.push(entry(
        "forceQuit",
        w.s("Vynutit ukončení…", "Force End…"),
        allowed,
        Some(force_confirm),
    ));
    if facts["suspended"].as_bool() == Some(true) {
        items.push(entry("resume", w.s("Pokračovat", "Resume"), allowed, None));
    } else {
        let confirm = dialog(
            w.s(&format!("Pozastavit {who}?"), &format!("Suspend {who_en}?")),
            w.s(
                "Proces se zastaví a nepoběží, dokud v tomto menu nezvolíš Pokračovat. Pozastavená aplikace nereaguje.",
                "The process stops and does not run until you choose Resume in this menu. A suspended app does not respond.",
            ),
            vec![button("suspend", w.s("Pozastavit", "Suspend"), false), cancel],
        );
        items.push(entry(
            "suspend",
            w.s("Pozastavit…", "Suspend…"),
            allowed,
            Some(confirm),
        ));
    }
    match refusal.as_deref() {
        Some("protected") => items.push(note(w.s(
            "Windows tento proces potřebuje — Thermo ho neukončí",
            "Windows needs this process — Thermo does not end it",
        ))),
        Some("thermo") => items.push(note(w.s(
            "Thermo ukončíš z jeho nabídky v oznamovací oblasti",
            "Quit Thermo from its notification-area menu",
        ))),
        Some("unverified") => items.push(note(w.s(
            "Čas startu není známý — PID nelze ověřit",
            "Start time unknown — the PID cannot be verified",
        ))),
        Some(_) => items.push(note(w.s("Není to proces", "Not a process"))),
        None => {
            let user = facts["user"].as_str().unwrap_or("?");
            if facts["ownedByUs"].as_bool() != Some(true) {
                items.push(note(w.s(
                    &format!("Patří uživateli {user} — bude potřeba souhlas správce (UAC)"),
                    &format!("Belongs to {user} — needs administrator approval (UAC)"),
                )));
            } else if facts["elevated"].as_bool() == Some(true) {
                items.push(note(w.s(
                    "Běží jako správce — bude potřeba souhlas správce (UAC)",
                    "Runs as administrator — needs administrator approval (UAC)",
                )));
            }
        }
    }
    json!({"title": title, "items": items})
}

fn remote_entries(w: &Words, facts: &Value, host: &str, who: &str, who_en: &str) -> Vec<Value> {
    let platform = facts["platform"].as_str().unwrap_or("unknown");
    if facts["supported"].as_bool() != Some(true) {
        return vec![note(match platform {
            "mac" | "unknown" => w.s(
                &format!("Ukončení na {host} potřebuje Thermo 0.17 tam"),
                &format!("Ending tasks on {host} needs Thermo 0.17 there"),
            ),
            "windows" => w.s(
                &format!(
                    "Ukončení na {host} potřebuje novější Thermo tam (build {} nebo novější)",
                    thermo_core::process_control::MINIMUM_PORT_BUILD
                ),
                &format!(
                    "Ending tasks on {host} needs a newer Thermo there (build {} or newer)",
                    thermo_core::process_control::MINIMUM_PORT_BUILD
                ),
            ),
            _ => w.s(
                "Procesy tohoto hostitele odsud ukončit nejde",
                "This host's processes cannot be ended from here",
            ),
        })];
    }
    let refusal = facts["refusal"].as_str();
    let allowed = refusal.is_none();
    let force = button(
        "remote:forceQuit",
        w.s("Vynutit ukončení", "Force End"),
        true,
    );
    let cancel = button("cancel", w.s("Zrušit", "Cancel"), false);
    let quit = dialog(
        w.s(
            &format!("Ukončit úlohu {who} na {host}?"),
            &format!("End task {who_en} on {host}?"),
        ),
        w.s(
            &format!("{host} požádá aplikaci o zavření (na Macu jako Ukončit v Docku, ve Windows zavřením jejích oken); může se zeptat na uložení dokumentů — na obrazovce toho počítače. Vynutit ukončení ji zavře hned."),
            &format!("{host} asks the app to close (on a Mac like Quit in the Dock, on Windows by closing its windows); it may ask to save documents — on that computer's screen. Force End ends it at once."),
        ),
        vec![
            button("remote:quit", w.s("Ukončit úlohu", "End Task"), false),
            force.clone(),
            cancel.clone(),
        ],
    );
    let force_dialog = dialog(
        w.s(
            &format!("Vynutit ukončení {who} na {host}?"),
            &format!("Force end {who_en} on {host}?"),
        ),
        w.s(
            &format!("Proces na {host} skončí okamžitě. Neuložené změny se ztratí."),
            &format!("The process on {host} ends at once. Unsaved changes are lost."),
        ),
        vec![force, cancel],
    );
    let mut out = vec![
        entry(
            "remote:quit",
            w.s(
                &format!("Ukončit úlohu na {host}…"),
                &format!("End Task on {host}…"),
            ),
            allowed,
            Some(quit),
        ),
        entry(
            "remote:forceQuit",
            w.s(
                &format!("Vynutit ukončení na {host}…"),
                &format!("Force End on {host}…"),
            ),
            allowed,
            Some(force_dialog),
        ),
    ];
    let system = if platform == "windows" {
        "Windows"
    } else {
        "macOS"
    };
    out.push(note(match refusal {
        Some("protected") => w.s(
            &format!("{system} tento proces potřebuje — Thermo ho neukončí"),
            &format!("{system} needs this process — Thermo does not end it"),
        ),
        Some("unverified") => w.s(
            "Čas startu není známý — PID nelze ověřit",
            "Start time unknown — the PID cannot be verified",
        ),
        Some(_) => w.s("Není to proces", "Not a process"),
        None => w.s(
            &format!("Musí být povoleno na {host}: Nastavení → Obecné"),
            &format!("Must be allowed on {host}: Settings → General"),
        ),
    }));
    out
}

/// "Show details…": labelled lines. A value `{"time": "<µs>"}` is a start time the page formats
/// (local date and how long ago); the page adds the row's CPU, GPU and memory.
#[tauri::command]
pub async fn process_details_view(app: AppHandle, pid: i64, birth: String, name: String) -> Value {
    let state = app.state::<AppState>();
    let w = Words { en: state.en() };
    let host = state.selected_host();
    if host != "local" {
        let host_name = state
            .remotes
            .facts(&host)
            .map(|f| f.name)
            .unwrap_or_else(|| "?".into());
        return json!({"title": name, "lines": [
            [w.s("Název", "Name"), name], ["PID", pid.to_string()],
            [w.s("Hostitel", "Host"), host_name], [w.s("Spuštěn", "Started"), {"time": birth}],
        ]});
    }
    let d = process::process_details(pid, birth.clone()).await;
    if d["unsupported"].as_bool() == Some(true) {
        return json!({"title": name, "lines": [
            [w.s("Název", "Name"), name], ["PID", pid.to_string()], [w.s("Spuštěn", "Started"), {"time": birth}],
        ]});
    }
    if d["alive"].as_bool() != Some(true) {
        return json!({"gone": true, "notice": w.s(
            &format!("Proces {name} (PID {pid}) už neběží."),
            &format!("Process {name} (PID {pid}) is no longer running."),
        )});
    }
    let mut lines: Vec<Value> = vec![
        json!([w.s("Název", "Name"), d["name"]]),
        json!(["PID", pid.to_string()]),
    ];
    if let Some(ppid) = d["parentPid"].as_u64() {
        let parent = d["parentName"]
            .as_str()
            .map(|n| format!("{n} · PID {ppid}"))
            .unwrap_or_else(|| format!("PID {ppid}"));
        lines.push(json!([w.s("Rodič", "Parent"), parent]));
    }
    let mut user = d["user"].as_str().unwrap_or("?").to_string();
    if d["elevated"].as_bool() == Some(true) {
        user += &w.s(" (jako správce)", " (as administrator)");
    }
    lines.push(json!([w.s("Uživatel", "User"), user]));
    lines.push(json!([w.s("Spuštěn", "Started"), {"time": d["started"]}]));
    lines.push(json!([
        w.s("Stav", "State"),
        if d["suspended"].as_bool() == Some(true) {
            w.s("pozastavený", "suspended")
        } else {
            w.s("běží", "running")
        }
    ]));
    if let Some(p) = d["path"].as_str() {
        lines.push(json!([w.s("Cesta", "Path"), p]));
    }
    if let Some(c) = d["commandLine"].as_str().filter(|c| !c.is_empty()) {
        lines.push(json!([w.s("Příkazový řádek", "Command line"), c]));
    }
    lines.push(json!([w.s("Vlákna", "Threads"), d["threads"].to_string()]));
    lines.push(json!([
        w.s("Čas CPU celkem", "Total CPU time"),
        thermo_core::process_control::uptime(d["cpuSeconds"].as_f64().unwrap_or(f64::NAN))
    ]));
    if let Some(m) = d["privateWorkingSet"].as_u64() {
        lines.push(json!([
            w.s("Paměť (soukromá)", "Memory (private)"),
            gib(m, w.en)
        ]));
    }
    json!({"title": d["name"], "lines": lines, "path": d["path"]})
}

fn gib(bytes: u64, en: bool) -> String {
    let g = bytes as f64 / (1u64 << 30) as f64;
    let text = if g >= 10.0 {
        format!("{g:.1} GB")
    } else {
        format!("{g:.2} GB")
    };
    if en {
        text
    } else {
        text.replace('.', ",")
    }
}

/// Runs one menu choice (after its confirmation). `host` is the shown host ("local" or an ID).
#[tauri::command]
pub async fn process_run(
    app: AppHandle,
    id: String,
    pid: i64,
    birth: String,
    name: String,
    host: String,
) -> Value {
    let w = Words {
        en: app.state::<AppState>().en(),
    };
    let who = format!("{name} (PID {pid})");
    let gone = || json!({"notice": w.s(&format!("Proces {who} už neběží."), &format!("Process {who} is no longer running."))});
    match id.as_str() {
        "front" | "reveal" => {
            let r = if id == "front" {
                process::process_front(pid, birth).await
            } else {
                process::process_reveal(pid, birth).await
            };
            match r["result"].as_str() {
                Some("done") => json!({}),
                Some("gone") => gone(),
                Some("noWindow") => {
                    json!({"notice": w.s(&format!("{who} nemá okno."), &format!("{who} has no window."))})
                }
                _ => failed(&w, &who, r["message"].as_str()),
            }
        }
        "stillRunning" => {
            if process::process_alive(pid, birth).await {
                json!({"notice": w.s(
                    &format!("{who} stále běží — případně zvol Vynutit ukončení v menu pravého tlačítka."),
                    &format!("{who} is still running — use Force End in the right-click menu if needed."),
                )})
            } else {
                json!({})
            }
        }
        "remote:quit" | "remote:forceQuit" => {
            let action = id.trim_start_matches("remote:").to_string();
            let r =
                process::remote_process_action(app.clone(), host, pid, birth, name, action).await;
            json!({"notice": r["text"]})
        }
        _ => {
            let (elevated, action) = match id.strip_prefix("elevated:") {
                Some(a) => (true, a.to_string()),
                None => (false, id.clone()),
            };
            if !["quit", "forceQuit", "suspend", "resume"].contains(&action.as_str()) {
                return json!({});
            }
            let r = if elevated {
                process::process_action_elevated(pid, birth, name.clone(), action.clone()).await
            } else {
                process::process_action(pid, birth, name.clone(), action.clone()).await
            };
            match r["result"].as_str() {
                Some("done") => done(&w, &who, &action),
                Some("gone") => gone(),
                Some("noWindow") => json!({"notice": w.s(
                    &format!("{who} nemá okno, které by šlo zavřít — použij Vynutit ukončení."),
                    &format!("{who} has no window to close — use Force End."),
                )}),
                Some("refused") => json!({"notice": w.s(
                    "Windows tento proces potřebuje — Thermo ho neukončí.",
                    "Windows needs this process — Thermo does not end it.",
                )}),
                Some("cancelled") => json!({}),
                Some("denied") => json!({"ask": dialog(
                    w.s(&format!("„{name}“ patří jinému uživateli nebo běží jako správce"), &format!("“{name}” belongs to another user or runs as administrator")),
                    w.s("Thermo to může udělat jen se souhlasem správce. Windows se na něj zeptá v dalším okně.",
                        "Thermo can do this only with administrator approval. Windows asks for it in the next window."),
                    vec![button(&format!("elevated:{action}"), w.s("Pokračovat…", "Continue…"), false),
                         button("cancel", w.s("Zrušit", "Cancel"), false)],
                )}),
                _ => failed(&w, &who, r["message"].as_str()),
            }
        }
    }
}

fn failed(w: &Words, who: &str, message: Option<&str>) -> Value {
    let m = message.map(|m| format!(" ({m})")).unwrap_or_default();
    json!({"notice": w.s(&format!("{who}: nepodařilo se{m}."), &format!("{who}: did not work{m}."))})
}

fn done(w: &Words, who: &str, action: &str) -> Value {
    match action {
        "quit" => json!({
            "notice": w.s(&format!("{who} dostal pokyn k ukončení."), &format!("{who} was asked to quit.")),
            "recheck": {"ms": 4000, "id": "stillRunning"},
        }),
        "forceQuit" => {
            json!({"notice": w.s(&format!("{who} byl ukončen."), &format!("{who} was ended."))})
        }
        "suspend" => json!({"notice": w.s(
            &format!("{who} je pozastavený — Pokračovat je v menu pravého tlačítka."),
            &format!("{who} is suspended — Resume is in the right-click menu."),
        )}),
        _ => {
            json!({"notice": w.s(&format!("{who} zase běží."), &format!("{who} is running again."))})
        }
    }
}

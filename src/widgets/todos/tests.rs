//! Widget-level tests: every Todoist write runs against scripted replies
//! (made-up data), never the network.

use super::model::tests::{day, task};
use super::todoist::tests::{form_field, Script, FULL_SYNC};
use super::todoist::Body;
use super::*;
use crate::secrets::MemoryStore;
use crate::settings::Settings;
use serde_json::json;

struct Harness {
    settings: Settings,
    options: Map<String, Value>,
    secrets: MemoryStore,
    dir: PathBuf,
    persist: bool,
    wake: Wake,
}

impl Harness {
    fn new(name: &str, options: Value) -> Harness {
        let dir = std::env::temp_dir().join(format!("dwell-todos-widget-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Harness {
            settings: Settings::default(),
            options: options.as_object().unwrap().clone(),
            secrets: MemoryStore::default(),
            dir,
            persist: true,
            wake: Wake::new(|| {}),
        }
    }

    fn env(&self) -> Env<'_> {
        Env {
            settings: &self.settings,
            options: &self.options,
            secrets: &self.secrets,
            data_dir: &self.dir,
            persist: self.persist,
            daemon: true,
            wake: &self.wake,
        }
    }

    /// Runs `update` until background requests have answered.
    fn settle(&self, widget: &mut Todos) {
        for _ in 0..400 {
            widget.update(&self.env(), &[], false);
            let idle = !widget.fetching && widget.busy.is_empty() && !widget.draft_busy && widget.writing == 0;
            if idle && widget.inbox.lock().unwrap().is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("requests never finished");
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn todoist(name: &str) -> Harness {
    todoist_with(name, json!({}))
}

fn todoist_with(name: &str, extra: Value) -> Harness {
    let mut options = json!({ "provider": "todoist", "apiToken": { "secret": "todos.apiToken" } });
    options.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let harness = Harness::new(name, options);
    crate::secrets::SecretStore::set(&harness.secrets, "todos.apiToken", "made-up-token").unwrap();
    harness
}

/// The script, with `{uuid}` in a reply replaced by the uuid of the Sync
/// command it answers (each command carries a fresh random one).
struct Replay(Arc<Script>);

impl todoist::Http for Replay {
    fn send(&self, method: &str, url: &str, token: &str, body: Option<Body>) -> Result<(u16, String), String> {
        let uuid = match body {
            Some(Body::Form(form)) => form_field(&format!("form:{form}"), "commands")
                .and_then(|commands| serde_json::from_str::<Value>(&commands).ok())
                .and_then(|commands| commands[0]["uuid"].as_str().map(str::to_string)),
            _ => None,
        };
        let reply = self.0.send(method, url, token, body)?;
        Ok((reply.0, reply.1.replace("{uuid}", uuid.as_deref().unwrap_or(""))))
    }
}

const OK: &str = r#"{"sync_status":{"{uuid}":"ok"},"temp_id_mapping":{}}"#;
const QUIET: &str = r#"{"full_sync":false,"items":[],"projects":[],"sync_token":"token-2"}"#;

fn scripted(replies: Vec<Result<(u16, &str), &str>>) -> (Todos, Arc<Script>) {
    let script = Arc::new(Script::new(replies));
    let mut widget = Todos::with_http(Arc::new(Replay(script.clone())));
    widget.undo_window = Duration::from_millis(60);
    widget.delete_window = Duration::from_millis(60);
    (widget, script)
}

fn urls(script: &Script) -> Vec<String> {
    script.sent().into_iter().map(|(method, url, _)| format!("{method} {url}")).collect()
}

fn full_sync(tasks: Value) -> String {
    json!({ "full_sync": true, "sync_token": "token-1", "items": tasks, "projects": [] }).to_string()
}

fn form(title: &str, priority: u8, date: &str, time: &str, notes: &str) -> Form {
    Form { title: title.into(), priority, date: date.into(), time: time.into(), notes: notes.into() }
}

#[test]
fn options_read_the_imported_kotlin_names() {
    let options = Options::parse(json!({ "provider": "todoist", "hideDone": true, "sort": "newest" }).as_object().unwrap());
    assert_eq!(options, Options { provider: Provider::Todoist, hide_done: true, sort: Sort::Newest, filter: None });
    let fallback = Options::parse(json!({ "sort": "random", "filter": "  " }).as_object().unwrap());
    assert_eq!((fallback.provider, fallback.sort, fallback.filter), (Provider::Local, Sort::Manual, None));
    assert_eq!(Options::parse(json!({ "provider": "jira" }).as_object().unwrap()).provider, Provider::Unknown("jira".into()));
}

#[test]
fn todoist_without_a_token_asks_for_one_and_never_falls_back_to_local() {
    let harness = Harness::new("no-token", json!({ "provider": "todoist" }));
    let (mut widget, script) = scripted(vec![]);
    harness.settle(&mut widget);
    assert_eq!(widget.blocker, Some(Blocker::NoToken { dev: false }));
    assert!(script.sent().is_empty());
    widget.act(Action::Submit("Buy milk".into()), &harness.env());
    assert!(!widget.draft_error.is_empty());
    assert!(!harness.dir.join(local::FILE).exists());
}

#[test]
fn todoist_syncs_once_in_full_then_only_asks_what_changed() {
    let harness = todoist("sync");
    let (mut widget, script) = scripted(vec![Ok((200, FULL_SYNC))]);
    harness.settle(&mut widget);
    assert!(widget.loaded && widget.blocker.is_none());
    assert_eq!(widget.tasks.len(), 2);
    // The inbox's task sorts before the other project's in manual order.
    let rent = widget.task("t2").unwrap();
    assert!(rent.project_order < widget.task("t1").unwrap().project_order);
    let cache: Cache = serde_json::from_str(&std::fs::read_to_string(harness.dir.join(CACHE_FILE)).unwrap()).unwrap();
    assert_eq!((cache.tasks.len(), cache.sync_token.as_deref()), (2, Some("token-1")));
    assert_eq!(form_field(script.sent()[0].2.as_deref().unwrap(), "sync_token").as_deref(), Some("*"));
    // The next sync waits for the interval.
    harness.settle(&mut widget);
    assert_eq!(script.sent().len(), 1);

    // A new widget (the next launch) shows the cache at once and asks only
    // for changes since its token; offline keeps it up, marked stale.
    let (mut again, script) = scripted(vec![Err("Can't reach Todoist")]);
    again.configure(&harness.env());
    assert!(again.loaded);
    harness.settle(&mut again);
    assert_eq!(form_field(script.sent()[0].2.as_deref().unwrap(), "sync_token").as_deref(), Some("token-1"));
    assert_eq!(again.tasks.len(), 2);
    assert_eq!(again.stale.as_deref(), Some("Can't reach Todoist"));
    assert!(again.blocker.is_none());
}

#[test]
fn incremental_changes_apply_and_rows_in_their_undo_window_stay() {
    let harness = todoist("incremental");
    let delta = r#"{ "full_sync": false, "sync_token": "token-2", "items": [
        { "id": "t1", "content": "Water the ferns", "checked": true },
        { "id": "t2", "content": "Pay rent (edited)", "priority": 3 },
        { "id": "t5", "content": "New from the phone", "project_id": "p2" } ], "projects": [] }"#;
    let (mut widget, _) = scripted(vec![Ok((200, FULL_SYNC)), Ok((200, delta))]);
    harness.settle(&mut widget);
    widget.next_fetch = None;
    harness.settle(&mut widget);
    let ids: Vec<&str> = widget.tasks.iter().map(|task| task.id.as_str()).collect();
    assert_eq!(ids, vec!["t2", "t5"]);
    assert_eq!(widget.task("t2").unwrap().title, "Pay rent (edited)");
    assert_eq!(widget.sync_token.as_deref(), Some("token-2"));
}

#[test]
fn dev_runs_write_no_cache() {
    let mut harness = todoist("dev-cache");
    harness.persist = false;
    let (mut widget, _) = scripted(vec![Ok((200, &full_sync(json!([]))))]);
    harness.settle(&mut widget);
    assert!(widget.loaded);
    assert!(!harness.dir.join(CACHE_FILE).exists());
}

#[test]
fn rejected_token_and_unreachable_without_data_block_the_list() {
    let harness = todoist("blocked");
    let (mut widget, _) = scripted(vec![Ok((401, ""))]);
    harness.settle(&mut widget);
    assert_eq!(widget.blocker, Some(Blocker::TokenRejected));
    // No more requests while the token is known bad.
    widget.next_fetch = None;
    harness.settle(&mut widget);

    let (mut offline, _) = scripted(vec![Err("Can't reach Todoist")]);
    harness.settle(&mut offline);
    assert_eq!(offline.blocker, Some(Blocker::Unreachable("Can't reach Todoist".into())));
}

fn two_tasks() -> String {
    full_sync(json!([{ "id": "t1", "content": "Made-up" }, { "id": "t2", "content": "Other" }]))
}

#[test]
fn completing_closes_in_todoist_and_undo_reopens() {
    let harness = todoist("complete");
    let page = two_tasks();
    let (mut widget, script) = scripted(vec![Ok((200, &page)), Ok((204, "")), Ok((204, ""))]);
    harness.settle(&mut widget);
    widget.act(Action::Complete("t1".into()), &harness.env());
    assert!(widget.tasks[0].done && widget.busy.contains("t1"));
    harness.settle(&mut widget);
    widget.act(Action::Undo("t1".into()), &harness.env());
    harness.settle(&mut widget);
    assert!(!widget.tasks[0].done);
    let urls = urls(&script);
    assert!(urls[1].ends_with("/tasks/t1/close"), "{urls:?}");
    assert!(urls[2].ends_with("/tasks/t1/reopen"), "{urls:?}");
}

#[test]
fn undo_pressed_before_the_close_answers_reopens_afterwards() {
    let harness = todoist("undo-race");
    let page = full_sync(json!([{ "id": "t1", "content": "Made-up" }]));
    let (mut widget, script) = scripted(vec![Ok((200, &page)), Ok((204, "")), Ok((204, ""))]);
    harness.settle(&mut widget);
    widget.act(Action::Complete("t1".into()), &harness.env());
    widget.act(Action::Undo("t1".into()), &harness.env());
    harness.settle(&mut widget);
    assert!(!widget.tasks[0].done);
    assert_eq!(script.sent().len(), 3);
}

#[test]
fn a_failed_close_puts_the_task_back_and_says_so() {
    let harness = todoist("close-fails");
    let page = full_sync(json!([{ "id": "t1", "content": "Made-up" }]));
    let (mut widget, _) = scripted(vec![Ok((200, &page)), Ok((503, ""))]);
    harness.settle(&mut widget);
    widget.act(Action::Complete("t1".into()), &harness.env());
    harness.settle(&mut widget);
    assert!(!widget.tasks[0].done);
    assert!(widget.recent.is_empty());
    let error = widget.write_error.clone().unwrap();
    assert!(error.contains("Made-up") && error.contains("503"), "{error}");
}

#[test]
fn a_sync_begun_before_a_write_is_discarded_and_its_token_not_kept() {
    let harness = todoist("epoch");
    let (mut widget, _) = scripted(vec![Ok((204, ""))]);
    widget.configure(&harness.env());
    widget.tasks = vec![task("t1", "Made-up", 1, None)];
    widget.loaded = true;
    widget.sync_token = Some("token-1".into());
    let stale_epoch = widget.epoch;
    widget.complete("t1", &harness.env());
    let stale = todoist::parse_sync(&json!({ "full_sync": false, "sync_token": "token-9",
        "items": [{ "id": "t1", "content": "Made-up", "checked": false }] }).to_string()).unwrap();
    widget.synced(stale_epoch, Ok(stale), &harness.env());
    assert!(widget.tasks[0].done, "a pre-close sync must not reopen the task");
    assert_eq!(widget.sync_token.as_deref(), Some("token-1"));
    assert_eq!(widget.next_fetch, None);
    widget.listed(stale_epoch, Ok(vec![task("t1", "Made-up", 1, None)]), &harness.env());
    assert!(widget.tasks[0].done);
}

#[test]
fn no_sync_starts_while_a_write_is_in_flight() {
    let harness = todoist("quiet");
    let (mut widget, script) = scripted(vec![Ok((200, &two_tasks()))]);
    harness.settle(&mut widget);
    widget.next_fetch = None;
    widget.busy.insert("t1".into());
    widget.update(&harness.env(), &[], false);
    assert!(!widget.fetching);
    assert_eq!(script.sent().len(), 1);
}

#[test]
fn a_filter_is_relisted_only_when_something_changed() {
    let harness = todoist_with("filter", json!({ "filter": "today | overdue" }));
    let page = r#"{"results":[{"id":"t1","content":"Made-up","project_id":"p2"}],"next_cursor":null}"#;
    let changed = r#"{"full_sync":false,"sync_token":"token-3","items":[{"id":"t7","content":"Elsewhere"}],"projects":[]}"#;
    let (mut widget, script) =
        scripted(vec![Ok((200, FULL_SYNC)), Ok((200, page)), Ok((200, QUIET)), Ok((200, changed)), Ok((200, page))]);
    harness.settle(&mut widget);
    assert_eq!(widget.tasks.len(), 1, "the filtered list, not the whole sync");
    widget.next_fetch = None;
    harness.settle(&mut widget);
    widget.next_fetch = None;
    harness.settle(&mut widget);
    let urls = urls(&script);
    assert!(urls[0].ends_with("/sync") && urls[1].contains("/tasks/filter?query=today%20%7C%20overdue"), "{urls:?}");
    assert!(urls[2].ends_with("/sync"), "a quiet sync doesn't re-list: {urls:?}");
    assert!(urls[3].ends_with("/sync") && urls[4].contains("/tasks/filter"), "{urls:?}");
    assert_eq!(urls.len(), 5);
}

#[test]
fn quick_add_failures_keep_the_text_and_explain() {
    let harness = todoist("add");
    let (mut widget, _) = scripted(vec![Ok((200, &full_sync(json!([])))), Err("Can't reach Todoist")]);
    harness.settle(&mut widget);
    widget.act(Action::Submit("   ".into()), &harness.env());
    assert!(widget.draft_error.starts_with("Type a task first"));
    widget.act(Action::Submit("Call Sam tomorrow".into()), &harness.env());
    harness.settle(&mut widget);
    assert!(widget.draft_error.contains("Your text is kept"), "{}", widget.draft_error);
    assert!(!widget.clear_draft);
}

#[test]
fn local_list_adds_completes_and_persists() {
    let harness = Harness::new("local", json!({}));
    let (mut widget, script) = scripted(vec![]);
    harness.settle(&mut widget);
    assert!(widget.loaded && widget.tasks.is_empty());
    widget.act(Action::Submit("Water the ferns tomorrow p1".into()), &harness.env());
    assert!(widget.clear_draft);
    let added = widget.tasks[0].clone();
    assert_eq!((added.title.as_str(), added.priority), ("Water the ferns", 4));
    assert!(added.due.is_some());
    widget.act(Action::Complete(added.id.clone()), &harness.env());
    let saved = local::load(&harness.dir.join(local::FILE)).unwrap().unwrap();
    assert!(saved[0].done);
    widget.act(Action::Undo(added.id), &harness.env());
    assert!(!local::load(&harness.dir.join(local::FILE)).unwrap().unwrap()[0].done);
    assert!(script.sent().is_empty());
}

#[test]
fn a_broken_local_file_is_never_overwritten() {
    let harness = Harness::new("local-broken", json!({ "provider": "local" }));
    let path = harness.dir.join(local::FILE);
    std::fs::write(&path, "{ not json").unwrap();
    let (mut widget, _) = scripted(vec![]);
    harness.settle(&mut widget);
    assert!(matches!(widget.blocker, Some(Blocker::LocalBroken(_))));
    widget.act(Action::Submit("New task".into()), &harness.env());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
}

#[test]
fn expired_undo_drops_closed_todoist_tasks() {
    let harness = todoist("expire");
    let (mut widget, _) = scripted(vec![]);
    widget.configure(&harness.env());
    let mut done = task("t1", "Made-up", 1, None);
    done.done = true;
    widget.tasks = vec![done, task("t2", "Other", 1, None)];
    widget.recent = vec![("t1".into(), Instant::now() - UNDO_WINDOW)];
    widget.expire_recent();
    assert_eq!(widget.tasks.len(), 1);
    assert!(widget.recent.is_empty());
}

#[test]
fn notices_name_the_fix() {
    let no_token = notice(&Blocker::NoToken { dev: false });
    assert!(no_token.body.contains("Todoist token"));
    assert_eq!(no_token.action_id, ACTION_SETTINGS);
    assert!(notice(&Blocker::NoToken { dev: true }).body.contains("--dev"));
    assert_eq!(notice(&Blocker::Unreachable("x".into())).action_id, ACTION_RETRY);
}

// ── the detail sheet ────────────────────────────────────────────────────

fn local_with(name: &str, tasks: Vec<Task>) -> (Harness, Todos) {
    let harness = Harness::new(name, json!({}));
    local::save(&harness.dir.join(local::FILE), &tasks).unwrap();
    let (mut widget, _) = scripted(vec![]);
    harness.settle(&mut widget);
    (harness, widget)
}

#[test]
fn local_edits_save_title_priority_date_time_and_notes() {
    let (harness, mut widget) = local_with("edit", vec![task("a", "Water the ferns", 1, None)]);
    widget.act(Action::Open { id: "a".into(), matrix: false }, &harness.env());
    let pushed = widget.detail.as_ref().unwrap().push.clone().unwrap();
    assert_eq!(pushed, form("Water the ferns", 1, "", "", ""));
    widget.act(Action::Save(form("Water the big fern", 3, "2026-12-24", "9:30", "Use the rain water\n")), &harness.env());
    assert!(widget.detail.is_none(), "a good save closes the sheet");
    let saved = &local::load(&harness.dir.join(local::FILE)).unwrap().unwrap()[0];
    assert_eq!((saved.title.as_str(), saved.priority, saved.description.as_str()), ("Water the big fern", 3, "Use the rain water"));
    assert_eq!(saved.due, Some(model::Due { date: day("2026-12-24"), time: chrono::NaiveTime::from_hms_opt(9, 30, 0) }));
}

#[test]
fn a_bad_form_says_what_to_fix_and_changes_nothing() {
    let (harness, mut widget) = local_with("bad-form", vec![task("a", "Water the ferns", 1, None)]);
    widget.act(Action::Open { id: "a".into(), matrix: false }, &harness.env());
    widget.act(Action::Save(form("  ", 1, "", "", "")), &harness.env());
    assert!(widget.detail.as_ref().unwrap().error.contains("title"));
    widget.act(Action::Save(form("Water", 1, "someday", "", "")), &harness.env());
    assert!(widget.detail.as_ref().unwrap().error.contains("isn't a date"));
    widget.act(Action::Save(form("Water", 1, "", "10:00", "")), &harness.env());
    assert!(widget.detail.as_ref().unwrap().error.contains("needs a date"));
    assert_eq!(local::load(&harness.dir.join(local::FILE)).unwrap().unwrap()[0].title, "Water the ferns");
}

#[test]
fn a_done_local_task_can_be_opened_and_marked_open_again() {
    let mut done = task("a", "Old chore", 1, None);
    done.done = true;
    let (harness, mut widget) = local_with("reopen", vec![done]);
    widget.act(Action::Open { id: "a".into(), matrix: false }, &harness.env());
    widget.act(Action::MarkDone, &harness.env());
    assert!(!local::load(&harness.dir.join(local::FILE)).unwrap().unwrap()[0].done);
}

#[test]
fn todoist_saves_send_only_changes_and_close_when_confirmed() {
    let harness = todoist("save");
    let page = full_sync(json!([{ "id": "t1", "content": "Made-up", "description": "Old note", "priority": 1 }]));
    let (mut widget, script) = scripted(vec![Ok((200, &page)), Ok((200, OK))]);
    harness.settle(&mut widget);
    widget.act(Action::Open { id: "t1".into(), matrix: false }, &harness.env());
    widget.act(Action::Save(form("Made-up", 4, "tomorrow", "", "Old note")), &harness.env());
    assert!(widget.detail.as_ref().unwrap().saving, "the sheet waits for Todoist");
    harness.settle(&mut widget);
    assert!(widget.detail.is_none());
    let task = widget.task("t1").unwrap();
    assert_eq!(task.priority, 4);
    let tomorrow = chrono::Local::now().date_naive() + chrono::Days::new(1);
    assert_eq!(task.due.unwrap().date, tomorrow);
    let (_, url, body) = script.sent().remove(1);
    assert!(url.ends_with("/sync"));
    let commands: Value = serde_json::from_str(&form_field(&body.unwrap(), "commands").unwrap()).unwrap();
    assert_eq!(
        commands[0]["args"],
        json!({ "id": "t1", "priority": 4, "due": { "date": tomorrow.format("%Y-%m-%d").to_string() } })
    );
}

#[test]
fn a_failed_todoist_save_keeps_the_sheet_and_the_typing() {
    let harness = todoist("save-fails");
    let page = full_sync(json!([{ "id": "t1", "content": "Made-up" }]));
    let (mut widget, _) = scripted(vec![Ok((200, &page)), Err("Can't reach Todoist")]);
    harness.settle(&mut widget);
    widget.act(Action::Open { id: "t1".into(), matrix: false }, &harness.env());
    // As a render would: the fields now hold what the user types.
    widget.detail.as_mut().unwrap().push.take();
    widget.act(Action::Save(form("Made-up, renamed", 1, "", "", "")), &harness.env());
    harness.settle(&mut widget);
    let detail = widget.detail.as_ref().unwrap();
    assert!(!detail.saving && detail.error.contains("press Save to try again"), "{}", detail.error);
    assert!(detail.push.is_none(), "the fields are not reset");
    assert_eq!(widget.task("t1").unwrap().title, "Made-up");
}

#[test]
fn a_recurring_date_is_never_rewritten() {
    let harness = todoist("recurring");
    let (mut widget, script) = scripted(vec![Ok((200, FULL_SYNC)), Ok((200, OK))]);
    harness.settle(&mut widget);
    widget.act(Action::Open { id: "t2".into(), matrix: false }, &harness.env());
    // Whatever the (hidden) date fields hold, only the title goes out.
    widget.act(Action::Save(form("Pay the rent", 4, "", "", "Transfer before noon")), &harness.env());
    harness.settle(&mut widget);
    let commands: Value = serde_json::from_str(&form_field(script.sent()[1].2.as_deref().unwrap(), "commands").unwrap()).unwrap();
    assert_eq!(commands[0]["args"], json!({ "id": "t2", "content": "Pay the rent" }));
    assert!(widget.task("t2").unwrap().due.is_some());
}

#[test]
fn notes_keep_their_marker_when_renamed() {
    let harness = todoist("note-title");
    let page = full_sync(json!([{ "id": "n1", "content": "* Shopping" }]));
    let (mut widget, script) = scripted(vec![Ok((200, &page)), Ok((200, OK))]);
    harness.settle(&mut widget);
    widget.act(Action::Open { id: "n1".into(), matrix: false }, &harness.env());
    widget.act(Action::Save(form("Groceries", 1, "", "", "")), &harness.env());
    harness.settle(&mut widget);
    let commands: Value = serde_json::from_str(&form_field(script.sent()[1].2.as_deref().unwrap(), "commands").unwrap()).unwrap();
    assert_eq!(commands[0]["args"]["content"], "* Groceries");
    assert_eq!(widget.task("n1").unwrap().title, "Groceries");
}

// ── deleting ────────────────────────────────────────────────────────────

#[test]
fn a_local_delete_leaves_the_file_at_once_and_undo_writes_it_back() {
    let (harness, mut widget) = local_with("delete", vec![task("a", "Keep me", 1, None), task("b", "Delete me", 1, None)]);
    let file = harness.dir.join(local::FILE);
    widget.act(Action::Open { id: "b".into(), matrix: false }, &harness.env());
    widget.act(Action::Delete, &harness.env());
    assert!(widget.detail.is_none());
    assert_eq!(local::load(&file).unwrap().unwrap().len(), 1);
    assert!(widget.task("b").is_some(), "the row stays, struck through, with Undo");
    widget.act(Action::Undo("b".into()), &harness.env());
    assert_eq!(local::load(&file).unwrap().unwrap().len(), 2);

    widget.act(Action::Open { id: "b".into(), matrix: false }, &harness.env());
    widget.act(Action::Delete, &harness.env());
    std::thread::sleep(widget.delete_window + Duration::from_millis(20));
    harness.settle(&mut widget);
    assert!(widget.task("b").is_none() && widget.deleting.is_empty());
    assert_eq!(local::load(&file).unwrap().unwrap().len(), 1);
}

#[test]
fn a_todoist_delete_waits_out_its_undo_window() {
    let harness = todoist("delete-wait");
    let (mut widget, script) = scripted(vec![Ok((200, &two_tasks())), Ok((204, ""))]);
    widget.delete_window = Duration::from_millis(250);
    harness.settle(&mut widget);
    widget.act(Action::Open { id: "t1".into(), matrix: false }, &harness.env());
    widget.act(Action::Delete, &harness.env());
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(script.sent().len(), 1, "nothing is sent inside the window");
    // No update calls at all from here: the dashboard may be hidden.
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(urls(&script)[1], "DELETE https://api.todoist.com/api/v1/tasks/t1");
    harness.settle(&mut widget);
    assert!(widget.task("t1").is_none() && widget.deleting.is_empty());
}

#[test]
fn undo_inside_the_window_means_no_request_at_all() {
    let harness = todoist("delete-undo");
    let (mut widget, script) = scripted(vec![Ok((200, &two_tasks()))]);
    widget.delete_window = Duration::from_millis(200);
    harness.settle(&mut widget);
    widget.act(Action::Open { id: "t1".into(), matrix: false }, &harness.env());
    widget.act(Action::Delete, &harness.env());
    widget.act(Action::Undo("t1".into()), &harness.env());
    std::thread::sleep(Duration::from_millis(400));
    harness.settle(&mut widget);
    assert_eq!(script.sent().len(), 1);
    assert!(widget.task("t1").is_some() && widget.deleting.is_empty());
}

#[test]
fn a_failed_delete_puts_the_row_back_and_a_missing_task_counts_as_deleted() {
    let harness = todoist("delete-fails");
    let (mut widget, _) = scripted(vec![Ok((200, &two_tasks())), Err("Can't reach Todoist"), Ok((404, ""))]);
    harness.settle(&mut widget);
    widget.act(Action::Open { id: "t1".into(), matrix: false }, &harness.env());
    widget.act(Action::Delete, &harness.env());
    std::thread::sleep(Duration::from_millis(200));
    harness.settle(&mut widget);
    assert!(widget.task("t1").is_some());
    assert!(widget.write_error.as_deref().unwrap().contains("still in Todoist"));

    widget.act(Action::Open { id: "t2".into(), matrix: false }, &harness.env());
    widget.act(Action::Delete, &harness.env());
    std::thread::sleep(Duration::from_millis(200));
    harness.settle(&mut widget);
    assert!(widget.task("t2").is_none());
}

#[test]
fn a_sync_never_brings_back_a_row_whose_delete_is_on_its_way() {
    let harness = todoist("delete-sync");
    let (mut widget, _) = scripted(vec![]);
    widget.configure(&harness.env());
    widget.tasks = vec![task("t1", "Made-up", 1, None), task("t2", "Other", 1, None)];
    widget.loaded = true;
    let state = Arc::new(Mutex::new(DeleteState::Sent));
    widget.deleting.insert("t1".into(), Deleting { since: Instant::now() - DELETE_WINDOW, task: task("t1", "Made-up", 1, None), state: Some(state) });
    widget.expire_recent();
    assert!(widget.task("t1").is_none());
    // No sync starts while the delete is in flight...
    widget.next_fetch = None;
    widget.update(&harness.env(), &[], false);
    assert!(!widget.fetching);
    // ...and one that was already running can't resurrect the row.
    let full = todoist::parse_sync(&two_tasks()).unwrap();
    widget.synced(widget.epoch, Ok(full), &harness.env());
    assert!(widget.task("t1").is_none() && widget.task("t2").is_some());
}

#[test]
fn a_new_configuration_cancels_pending_deletes() {
    let harness = todoist("delete-reconfigure");
    let (mut widget, script) = scripted(vec![Ok((200, &two_tasks())), Ok((200, &two_tasks()))]);
    widget.delete_window = Duration::from_millis(150);
    harness.settle(&mut widget);
    widget.act(Action::Open { id: "t1".into(), matrix: false }, &harness.env());
    widget.act(Action::Delete, &harness.env());
    widget.configure(&harness.env());
    std::thread::sleep(Duration::from_millis(350));
    assert!(urls(&script).iter().all(|url| !url.starts_with("DELETE")));
}

// ── the matrix ──────────────────────────────────────────────────────────

#[test]
fn a_priority_only_drop_applies_at_once_and_rolls_back_if_refused() {
    let harness = todoist("drop");
    let page = full_sync(json!([{ "id": "t1", "content": "Made-up", "priority": 1 }]));
    let refused = r#"{"sync_status":{"{uuid}":{"error":"Invalid argument value","http_code":400}}}"#;
    let (mut widget, script) = scripted(vec![Ok((200, &page)), Ok((200, OK)), Ok((200, refused))]);
    harness.settle(&mut widget);
    // Drop (p4, undated) -> Schedule (important, not urgent): p1, no date needed.
    widget.act(Action::Drop { id: "t1".into(), quadrant: Quadrant::Schedule }, &harness.env());
    assert_eq!(widget.task("t1").unwrap().priority, 4, "shown before Todoist answers");
    harness.settle(&mut widget);
    let commands: Value = serde_json::from_str(&form_field(script.sent()[1].2.as_deref().unwrap(), "commands").unwrap()).unwrap();
    assert_eq!(commands[0]["args"], json!({ "id": "t1", "priority": 4 }));

    widget.act(Action::Drop { id: "t1".into(), quadrant: Quadrant::Drop }, &harness.env());
    harness.settle(&mut widget);
    assert_eq!(widget.task("t1").unwrap().priority, 4, "put back");
    assert!(widget.write_error.as_deref().unwrap().contains("Invalid argument value"));
}

#[test]
fn a_drop_that_needs_a_date_opens_the_sheet_with_one_suggested() {
    let (harness, mut widget) = local_with("drop-date", vec![task("a", "Someday", 2, None)]);
    widget.act(Action::Drop { id: "a".into(), quadrant: Quadrant::Do }, &harness.env());
    let detail = widget.detail.as_ref().unwrap();
    let today = chrono::Local::now().date_naive().format("%Y-%m-%d").to_string();
    assert_eq!(detail.push.as_ref().unwrap(), &form("Someday", 4, &today, "", ""));
    assert!(detail.hint.starts_with("DO is"));
    // Nothing changed until Save.
    assert_eq!(widget.task("a").unwrap().priority, 2);
    let pushed = detail.push.clone().unwrap();
    widget.act(Action::Save(pushed), &harness.env());
    let saved = &local::load(&harness.dir.join(local::FILE)).unwrap().unwrap()[0];
    assert_eq!(model::quadrant(saved, chrono::Local::now().date_naive()), Quadrant::Do);
}

#[test]
fn quadrant_chips_fill_the_form_without_touching_title_or_notes() {
    let (harness, mut widget) = local_with("pick", vec![task("a", "Someday", 4, None)]);
    widget.act(Action::Open { id: "a".into(), matrix: true }, &harness.env());
    widget.act(Action::Pick { quadrant: Quadrant::Delegate, form: form("Typed title", 4, "", "", "typed") }, &harness.env());
    let detail = widget.detail.as_ref().unwrap();
    assert!(detail.push_schedule_only);
    let push = detail.push.as_ref().unwrap();
    let today = chrono::Local::now().date_naive().format("%Y-%m-%d").to_string();
    assert_eq!((push.priority, push.date.as_str()), (1, today.as_str()));
}

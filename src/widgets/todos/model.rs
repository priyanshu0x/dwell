//! Provider-neutral tasks and the rules the views share: how tasks are
//! grouped and ordered, what "up next" means, the Eisenhower buckets, due
//! labels, and the small quick-add syntax of the local list. Pure, so every
//! rule is testable without a window or a network.

use chrono::{Datelike, NaiveDate, NaiveTime, Timelike};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A task from any provider. Priorities use Todoist's API scale: 1 normal
/// ... 4 urgent (shown to users as p4 ... p1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    /// Opaque, provider-defined.
    pub id: String,
    /// As the provider stores it; Todoist titles may hold Markdown.
    pub title: String,
    pub priority: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<Due>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub done: bool,
    /// The provider's own ordering (Todoist `child_order`, local creation).
    #[serde(default)]
    pub order: i64,
    /// Milliseconds since the Unix epoch; 0 when unknown.
    #[serde(default)]
    pub created_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_ms: Option<i64>,
    /// A note rather than a task (Todoist's "* " prefix): listed, never
    /// completed, never counted or suggested.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub note: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Due {
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<NaiveTime>,
}

pub fn clamp_priority(priority: i64) -> u8 {
    priority.clamp(1, 4) as u8
}

/// How undated tasks are ordered (`widgets.todos.sort`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// The provider's order: what the user arranged in Todoist, or the
    /// order tasks were added locally.
    #[default]
    Manual,
    Newest,
    Oldest,
    Alphabetical,
}

impl Sort {
    pub fn parse(value: &str) -> Option<Sort> {
        match value {
            "manual" => Some(Sort::Manual),
            "newest" => Some(Sort::Newest),
            "oldest" => Some(Sort::Oldest),
            "alphabetical" => Some(Sort::Alphabetical),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Overdue,
    Today,
    Upcoming,
    NoDate,
    Done,
}

impl Section {
    pub fn label(self) -> &'static str {
        match self {
            Section::Overdue => "OVERDUE",
            Section::Today => "TODAY",
            Section::Upcoming => "UPCOMING",
            Section::NoDate => "NO DATE",
            Section::Done => "DONE",
        }
    }
}

pub fn section_of(task: &Task, today: NaiveDate) -> Section {
    if task.done {
        return Section::Done;
    }
    match task.due {
        None => Section::NoDate,
        Some(due) if due.date < today => Section::Overdue,
        Some(due) if due.date == today => Section::Today,
        Some(_) => Section::Upcoming,
    }
}

/// A top-level task with its open subtasks counted (subtasks are rolled up
/// under their parent rather than listed).
#[derive(Clone, Debug, PartialEq)]
pub struct Item<'a> {
    pub task: &'a Task,
    pub subtasks: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group<'a> {
    pub section: Section,
    pub items: Vec<Item<'a>>,
}

/// Tasks shown at the top level: those without a parent, and subtasks whose
/// parent isn't in the list (a Todoist filter can match a subtask alone).
fn top_level<'a>(tasks: &'a [Task], hide_done: bool) -> Vec<Item<'a>> {
    let mut open_children: HashMap<&str, usize> = HashMap::new();
    for task in tasks {
        if let Some(parent) = task.parent_id.as_deref() {
            if !task.done {
                *open_children.entry(parent).or_default() += 1;
            }
        }
    }
    let present = |id: &str| tasks.iter().any(|task| task.id == id);
    tasks
        .iter()
        .filter(|task| task.parent_id.as_deref().is_none_or(|parent| !present(parent)))
        .filter(|task| !(hide_done && task.done))
        .map(|task| Item { task, subtasks: open_children.get(task.id.as_str()).copied().unwrap_or(0) })
        .collect()
}

fn by_due(a: &Task, b: &Task) -> std::cmp::Ordering {
    let key = |task: &Task| (task.due.map(|due| due.date), task.due.and_then(|due| due.time));
    key(a).cmp(&key(b)).then(b.priority.cmp(&a.priority)).then(a.order.cmp(&b.order))
}

fn by_undated(sort: Sort) -> impl Fn(&Task, &Task) -> std::cmp::Ordering {
    move |a, b| {
        b.priority.cmp(&a.priority).then_with(|| match sort {
            Sort::Manual => a.order.cmp(&b.order),
            Sort::Newest => b.created_ms.cmp(&a.created_ms),
            Sort::Oldest => a.created_ms.cmp(&b.created_ms),
            Sort::Alphabetical => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
        })
    }
}

/// The list view: open tasks by due date (overdue, today, upcoming, no
/// date), then completed ones. Empty groups are dropped.
pub fn arrange(tasks: &[Task], today: NaiveDate, hide_done: bool, sort: Sort) -> Vec<Group<'_>> {
    let items = top_level(tasks, hide_done);
    let order = [Section::Overdue, Section::Today, Section::Upcoming, Section::NoDate, Section::Done];
    order
        .into_iter()
        .filter_map(|section| {
            let mut group: Vec<Item> = items.iter().filter(|item| section_of(item.task, today) == section).cloned().collect();
            match section {
                Section::NoDate => group.sort_by(|a, b| by_undated(sort)(a.task, b.task)),
                Section::Done => group.sort_by(|a, b| b.task.done_ms.cmp(&a.task.done_ms)),
                _ => group.sort_by(|a, b| by_due(a.task, b.task)),
            }
            (!group.is_empty()).then_some(Group { section, items: group })
        })
        .collect()
}

/// Open tasks in the order to do them: overdue and today's first (as the
/// list orders them), then the rest by priority, then by date.
pub fn ranked(tasks: &[Task], today: NaiveDate, sort: Sort) -> Vec<Item<'_>> {
    let mut items: Vec<Item> = top_level(tasks, true).into_iter().filter(|item| !item.task.note).collect();
    let pressing = |task: &Task| matches!(section_of(task, today), Section::Overdue | Section::Today);
    items.sort_by(|a, b| {
        pressing(b.task).cmp(&pressing(a.task)).then_with(|| {
            if pressing(a.task) {
                by_due(a.task, b.task)
            } else {
                let date = |task: &Task| task.due.map_or(NaiveDate::MAX, |due| due.date);
                b.task
                    .priority
                    .cmp(&a.task.priority)
                    .then(date(a.task).cmp(&date(b.task)))
                    .then_with(|| by_undated(sort)(a.task, b.task))
            }
        })
    });
    items
}

/// Eisenhower quadrants, in reading order of the 2x2 grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quadrant {
    Do,
    Schedule,
    Delegate,
    Drop,
}

impl Quadrant {
    pub const ALL: [Quadrant; 4] = [Quadrant::Do, Quadrant::Schedule, Quadrant::Delegate, Quadrant::Drop];

    pub fn label(self) -> &'static str {
        match self {
            Quadrant::Do => "DO",
            Quadrant::Schedule => "SCHEDULE",
            Quadrant::Delegate => "DELEGATE",
            Quadrant::Drop => "DROP",
        }
    }
}

/// Important is p1/p2; urgent is due today or earlier.
pub fn quadrant(task: &Task, today: NaiveDate) -> Quadrant {
    let important = task.priority >= 3;
    let urgent = task.due.is_some_and(|due| due.date <= today);
    match (important, urgent) {
        (true, true) => Quadrant::Do,
        (true, false) => Quadrant::Schedule,
        (false, true) => Quadrant::Delegate,
        (false, false) => Quadrant::Drop,
    }
}

pub fn matrix(tasks: &[Task], today: NaiveDate) -> [Vec<Item<'_>>; 4] {
    let mut buckets: [Vec<Item>; 4] = Default::default();
    for item in top_level(tasks, true).into_iter().filter(|item| !item.task.note) {
        let at = Quadrant::ALL.iter().position(|q| *q == quadrant(item.task, today)).unwrap_or(3);
        buckets[at].push(item);
    }
    for bucket in &mut buckets {
        bucket.sort_by(|a, b| {
            let date = |task: &Task| task.due.map_or(NaiveDate::MAX, |due| due.date);
            date(a.task).cmp(&date(b.task)).then(b.task.priority.cmp(&a.task.priority)).then(a.task.order.cmp(&b.task.order))
        });
    }
    buckets
}

/// Colour of a due label; the numeric value is what the UI switches on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Calm = 0,
    Today = 1,
    Late = 2,
}

pub fn format_clock(time: NaiveTime, hour24: bool) -> String {
    if hour24 {
        return time.format("%H:%M").to_string();
    }
    let hour = match time.hour() % 12 {
        0 => 12,
        hour => hour,
    };
    format!("{hour}:{:02} {}", time.minute(), if time.hour() < 12 { "AM" } else { "PM" })
}

/// Short relative label. `in_today_section` drops the word "Today" where a
/// TODAY header already says it.
pub fn due_label(due: Due, today: NaiveDate, hour24: bool, in_today_section: bool) -> (String, Tone) {
    let days = (due.date - today).num_days();
    let time = due.time.map(|time| format_clock(time, hour24));
    let with_time = |word: &str| match &time {
        Some(time) => format!("{word} {time}"),
        None => word.to_string(),
    };
    match days {
        ..=-2 => (format!("{} days late", -days), Tone::Late),
        -1 => ("Yesterday".to_string(), Tone::Late),
        0 if in_today_section => (time.unwrap_or_default(), Tone::Today),
        0 => (with_time("Today"), Tone::Today),
        1 => (with_time("Tomorrow"), Tone::Calm),
        2..=6 => (with_time(&due.date.format("%a").to_string()), Tone::Calm),
        _ if due.date.year() == today.year() => (due.date.format("%b %-d").to_string(), Tone::Calm),
        _ => (due.date.format("%b %-d %Y").to_string(), Tone::Calm),
    }
}

/// Todoist titles are Markdown; the dashboard shows plain text. Links keep
/// their label, emphasis marks go, bare URLs lose their scheme.
pub fn plain_title(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find("](").and_then(|close| {
            let target = &after[close + 2..];
            target.find(')').map(|end| (close, close + 2 + end + 1))
        });
        match link {
            Some((close, consumed)) => {
                text.push_str(&rest[..open]);
                text.push_str(&after[..close]);
                rest = &after[consumed..];
            }
            None => {
                text.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    text.push_str(rest);
    for mark in ["**", "__", "~~", "`"] {
        text = text.replace(mark, "");
    }
    text.split_whitespace()
        .map(|word| {
            let bare = word.strip_prefix("https://").or_else(|| word.strip_prefix("http://"));
            match bare {
                Some(rest) => rest.strip_prefix("www.").unwrap_or(rest).trim_end_matches('/').to_string(),
                None => word.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A local task typed into the add field: `p1`..`p4` anywhere sets the
/// priority, a trailing `today` or `tomorrow` the due date (the same words
/// Todoist's quick add understands).
#[derive(Debug, PartialEq)]
pub struct Quick {
    pub title: String,
    pub priority: u8,
    pub due: Option<NaiveDate>,
}

pub fn parse_quick(text: &str, today: NaiveDate) -> Quick {
    let mut priority = 1;
    let mut words: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        match word.to_ascii_lowercase().as_str() {
            "p1" => priority = 4,
            "p2" => priority = 3,
            "p3" => priority = 2,
            "p4" => priority = 1,
            _ => words.push(word),
        }
    }
    let due = match words.last().map(|word| word.to_ascii_lowercase()) {
        Some(word) if word == "today" => Some(today),
        Some(word) if word == "tomorrow" => today.succ_opt(),
        _ => None,
    };
    if due.is_some() {
        words.pop();
    }
    Quick { title: words.join(" "), priority, due }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    pub fn task(id: &str, title: &str, priority: u8, due: Option<&str>) -> Task {
        Task {
            id: id.into(),
            title: title.into(),
            priority,
            due: due.map(|date| Due { date: day(date), time: None }),
            parent_id: None,
            done: false,
            order: 0,
            created_ms: 0,
            done_ms: None,
            note: false,
        }
    }

    const TODAY: &str = "2026-12-07";

    fn sample() -> Vec<Task> {
        let mut tasks = vec![
            task("a", "Water the plants", 1, None),
            task("b", "Renew passport", 4, Some("2026-12-05")),
            task("c", "Book dentist", 1, Some("2026-12-07")),
            task("d", "Send invoice", 3, Some("2026-12-07")),
            task("e", "Plan trip", 2, Some("2026-12-20")),
            task("f", "Read a chapter", 3, None),
            task("g", "Buy stamps", 1, None),
        ];
        tasks[0].order = 2;
        tasks[6].order = 1;
        let mut sub = task("s1", "Find old passport", 1, None);
        sub.parent_id = Some("b".into());
        tasks.push(sub);
        let mut done = task("h", "Call the bank", 1, None);
        done.done = true;
        done.done_ms = Some(5);
        tasks.push(done);
        tasks
    }

    fn ids(items: &[Item]) -> Vec<String> {
        items.iter().map(|item| item.task.id.clone()).collect()
    }

    #[test]
    fn list_groups_by_due_and_rolls_up_subtasks() {
        let tasks = sample();
        let groups = arrange(&tasks, day(TODAY), false, Sort::Manual);
        let shape: Vec<(Section, Vec<String>)> = groups.iter().map(|g| (g.section, ids(&g.items))).collect();
        assert_eq!(
            shape,
            vec![
                (Section::Overdue, vec!["b".to_string()]),
                (Section::Today, vec!["d".into(), "c".into()]),
                (Section::Upcoming, vec!["e".into()]),
                (Section::NoDate, vec!["f".into(), "g".into(), "a".into()]),
                (Section::Done, vec!["h".into()]),
            ]
        );
        assert_eq!(groups[0].items[0].subtasks, 1);
        assert!(arrange(&tasks, day(TODAY), true, Sort::Manual).iter().all(|g| g.section != Section::Done));
    }

    #[test]
    fn orphaned_subtasks_are_shown_on_their_own() {
        let mut sub = task("s", "Lonely subtask", 1, None);
        sub.parent_id = Some("missing".into());
        let tasks = vec![sub];
        assert_eq!(ids(&arrange(&tasks, day(TODAY), false, Sort::Manual)[0].items), vec!["s"]);
    }

    #[test]
    fn undated_sort_modes() {
        let mut tasks = vec![task("x", "beta", 1, None), task("y", "Alpha", 1, None)];
        tasks[0].created_ms = 10;
        tasks[1].created_ms = 20;
        tasks[1].order = 5;
        let first = |sort| arrange(&tasks, day(TODAY), false, sort)[0].items[0].task.id.clone();
        assert_eq!(first(Sort::Manual), "x");
        assert_eq!(first(Sort::Newest), "y");
        assert_eq!(first(Sort::Oldest), "x");
        assert_eq!(first(Sort::Alphabetical), "y");
    }

    #[test]
    fn up_next_puts_pressing_work_first_then_priority() {
        let tasks = sample();
        assert_eq!(ids(&ranked(&tasks, day(TODAY), Sort::Manual)), vec!["b", "d", "c", "f", "e", "g", "a"]);
    }

    #[test]
    fn notes_are_listed_but_never_suggested() {
        let mut tasks = sample();
        tasks[1].note = true;
        assert!(!ids(&ranked(&tasks, day(TODAY), Sort::Manual)).contains(&"b".to_string()));
        assert!(!ids(&matrix(&tasks, day(TODAY))[0]).contains(&"b".to_string()));
        assert_eq!(ids(&arrange(&tasks, day(TODAY), false, Sort::Manual)[0].items), vec!["b"]);
    }

    #[test]
    fn eisenhower_buckets() {
        let tasks = sample();
        let buckets = matrix(&tasks, day(TODAY));
        assert_eq!(ids(&buckets[0]), vec!["b", "d"]);
        assert_eq!(ids(&buckets[1]), vec!["f"]);
        assert_eq!(ids(&buckets[2]), vec!["c"]);
        assert_eq!(ids(&buckets[3]), vec!["e", "g", "a"]);
    }

    #[test]
    fn due_labels() {
        let today = day(TODAY);
        let due = |date: &str| Due { date: day(date), time: None };
        assert_eq!(due_label(due("2026-12-06"), today, true, false), ("Yesterday".into(), Tone::Late));
        assert_eq!(due_label(due("2026-12-02"), today, true, false), ("5 days late".into(), Tone::Late));
        assert_eq!(due_label(due(TODAY), today, true, false), ("Today".into(), Tone::Today));
        assert_eq!(due_label(due(TODAY), today, true, true), ("".into(), Tone::Today));
        let timed = Due { date: today, time: NaiveTime::from_hms_opt(14, 5, 0) };
        assert_eq!(due_label(timed, today, true, true).0, "14:05");
        assert_eq!(due_label(timed, today, false, false).0, "Today 2:05 PM");
        assert_eq!(due_label(due("2026-12-08"), today, true, false).0, "Tomorrow");
        assert_eq!(due_label(due("2026-12-11"), today, true, false).0, "Fri");
        assert_eq!(due_label(due("2026-12-25"), today, true, false), ("Dec 25".into(), Tone::Calm));
        assert_eq!(due_label(due("2027-01-04"), today, true, false).0, "Jan 4 2027");
    }

    #[test]
    fn markdown_titles_become_plain_text() {
        assert_eq!(plain_title("Read [the RFC](https://example.com/rfc) **today**"), "Read the RFC today");
        assert_eq!(plain_title("Check https://www.example.com/a/ now"), "Check example.com/a now");
        assert_eq!(plain_title("Fix `parse()` in [x"), "Fix parse() in [x");
        assert_eq!(plain_title("  spaced   out  "), "spaced out");
    }

    #[test]
    fn quick_add_syntax() {
        let today = day(TODAY);
        assert_eq!(parse_quick("Call Sam tomorrow p2", today), Quick { title: "Call Sam".into(), priority: 3, due: Some(day("2026-12-08")) });
        assert_eq!(parse_quick("P1 file taxes today", today), Quick { title: "file taxes".into(), priority: 4, due: Some(today) });
        assert_eq!(parse_quick("Plan today's work", today).due, None);
        assert_eq!(parse_quick("p3", today).title, "");
    }
}

//! Turns tasks and widget state into the rows and strings the tile shows.
//! Free of UI types so the wording and ordering are testable.

use super::model::{self, Quadrant, Section, Sort, Task, Tone};
use chrono::NaiveDate;
use std::collections::HashSet;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Task = 0,
    Header = 1,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub kind: Kind,
    pub id: String,
    pub title: String,
    /// The title with its Markdown drawn (bold, links...), when it has any;
    /// rows without stay plain text, which elides.
    pub rich: bool,
    pub styled: slint::StyledText,
    /// Due label for tasks; the count for headers.
    pub meta: String,
    pub tone: Tone,
    pub priority: u8,
    pub subtasks: usize,
    pub done: bool,
    /// Just completed: drawn struck through, with Undo.
    pub undoable: bool,
    /// A request for this task is in flight.
    pub busy: bool,
    /// Can't be completed (a Todoist note).
    pub note: bool,
    /// Deleted inside the undo window: drawn struck through, with Undo.
    pub deleted: bool,
}

/// Completed rows drawn under DONE. The local list keeps every completed
/// task for good; drawing them all would bury the open ones and cost a row
/// per task on every change.
pub const DONE_SHOWN: usize = 20;

/// What the view needs to know beyond the tasks.
pub struct Context<'a> {
    pub today: NaiveDate,
    pub hour24: bool,
    pub hide_done: bool,
    pub sort: Sort,
    /// Completed inside the undo window.
    pub recent: &'a HashSet<String>,
    /// Deleted inside the undo window.
    pub deleting: &'a HashSet<String>,
    pub busy: &'a HashSet<String>,
}

/// Tasks completed or deleted in the undo window are laid out as if still
/// open, so the row stays where the user clicked it instead of jumping away.
fn as_laid_out(tasks: &[Task], cx: &Context) -> Vec<Task> {
    tasks
        .iter()
        .map(|task| {
            let mut task = task.clone();
            if cx.recent.contains(&task.id) || cx.deleting.contains(&task.id) {
                task.done = false;
            }
            task
        })
        .collect()
}

fn row(item: &model::Item, cx: &Context, in_today: bool) -> Row {
    let task = item.task;
    let (meta, tone) = match task.due {
        Some(due) if !task.done => model::due_label(due, cx.today, cx.hour24, in_today),
        _ => (String::new(), Tone::Calm),
    };
    let deleted = cx.deleting.contains(&task.id);
    let undoable = deleted || cx.recent.contains(&task.id);
    let title = super::markup::title(&task.title, false);
    Row {
        kind: Kind::Task,
        id: task.id.clone(),
        title: title.plain,
        rich: title.rich,
        styled: title.styled,
        meta,
        tone,
        priority: task.priority,
        subtasks: item.subtasks,
        done: task.done || undoable,
        undoable,
        busy: cx.busy.contains(&task.id),
        note: task.note,
        deleted,
    }
}

fn header(section: Section, count: usize) -> Row {
    Row {
        kind: Kind::Header,
        id: String::new(),
        title: section.label().to_string(),
        rich: false,
        styled: Default::default(),
        meta: count.to_string(),
        tone: match section {
            Section::Overdue => Tone::Late,
            Section::Today => Tone::Today,
            _ => Tone::Calm,
        },
        priority: 1,
        subtasks: 0,
        done: false,
        undoable: false,
        busy: false,
        note: false,
        deleted: false,
    }
}

/// The list variant: grouped rows with headers. Headers only appear when
/// some open task has a date; otherwise a lone "NO DATE" header is noise.
pub fn list_rows(tasks: &[Task], cx: &Context) -> Vec<Row> {
    let laid_out = as_laid_out(tasks, cx);
    let groups = model::arrange(&laid_out, cx.today, cx.hide_done, cx.sort);
    let dated = groups.iter().any(|group| matches!(group.section, Section::Overdue | Section::Today | Section::Upcoming));
    let mut rows = Vec::new();
    for group in &groups {
        if dated || group.section == Section::Done {
            rows.push(header(group.section, group.items.len()));
        }
        let in_today = dated && group.section == Section::Today;
        let shown = if group.section == Section::Done { DONE_SHOWN } else { usize::MAX };
        rows.extend(group.items.iter().take(shown).map(|item| row(item, cx, in_today)));
    }
    rows
}

/// Playful has no date headers. Keep today's label on each task and keep
/// pending completions in the open list until the undo window expires.
pub struct PlayfulList {
    pub open: Vec<Row>,
    pub done: Vec<Row>,
    pub done_count: usize,
}

pub fn playful_list(tasks: &[Task], cx: &Context) -> PlayfulList {
    let laid_out = as_laid_out(tasks, cx);
    let mut list = PlayfulList { open: Vec::new(), done: Vec::new(), done_count: 0 };
    for group in model::arrange(&laid_out, cx.today, cx.hide_done, cx.sort) {
        if group.section == Section::Done {
            list.done_count = group.items.len();
            list.done.extend(group.items.iter().take(DONE_SHOWN).map(|item| row(item, cx, false)));
        } else {
            list.open.extend(group.items.iter().map(|item| row(item, cx, false)));
        }
    }
    list
}

/// The focus variant: the one task to do next, then a few more.
pub fn focus_rows(tasks: &[Task], cx: &Context, then: usize) -> (Option<Row>, Vec<Row>) {
    let laid_out = as_laid_out(tasks, cx);
    let ranked = model::ranked(&laid_out, cx.today, cx.sort);
    let mut rows = ranked.iter().take(then + 1).map(|item| row(item, cx, false));
    (rows.next(), rows.collect())
}

pub struct Cell {
    pub quadrant: Quadrant,
    pub count: usize,
    pub rows: Vec<Row>,
}

pub fn matrix_cells(tasks: &[Task], cx: &Context, per_cell: usize) -> Vec<Cell> {
    let laid_out = as_laid_out(tasks, cx);
    let buckets = model::matrix(&laid_out, cx.today);
    Quadrant::ALL
        .iter()
        .zip(buckets.iter())
        .map(|(quadrant, items)| Cell {
            quadrant: *quadrant,
            count: items.len(),
            rows: items.iter().take(per_cell).map(|item| row(item, cx, false)).collect(),
        })
        .collect()
}

pub struct Counts {
    pub open: usize,
    pub late: usize,
    pub today: usize,
}

/// Open top-level tasks, leaving out those being deleted.
pub fn counts(tasks: &[Task], today: NaiveDate, deleting: &HashSet<String>) -> Counts {
    let open: Vec<&Task> = tasks
        .iter()
        .filter(|task| !task.done && !task.note && task.parent_id.is_none() && !deleting.contains(&task.id))
        .collect();
    let in_section = |section| open.iter().filter(|task| model::section_of(task, today) == section).count();
    Counts { open: open.len(), late: in_section(Section::Overdue), today: in_section(Section::Today) }
}

/// The Topbar's second line, e.g. "6 OPEN · 2 LATE". Lateness wins over
/// today's count: it is the one that needs attention.
pub fn subtitle(counts: &Counts) -> String {
    let open = match counts.open {
        0 => "NOTHING OPEN".to_string(),
        n => format!("{n} OPEN"),
    };
    if counts.late > 0 {
        format!("{open} · {} LATE", counts.late)
    } else if counts.today > 0 {
        format!("{open} · {} TODAY", counts.today)
    } else {
        open
    }
}

pub fn age(age: Duration) -> String {
    match age.as_secs() {
        0..=89 => "a minute ago".to_string(),
        secs @ 90..=3599 => format!("{} min ago", (secs + 30) / 60),
        secs @ 3600..=86_399 => format!("{} h ago", secs / 3600),
        secs => format!("{} days ago", secs / 86_400),
    }
}

/// The amber footer line while an older list is on screen.
pub fn stale_status(reason: &str, age_of_list: Option<Duration>) -> String {
    match age_of_list {
        Some(old) => format!("{reason} · showing the list from {}", age(old)),
        None => format!("{reason} · showing the last list"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::tests::{day, task};
    use super::*;

    fn cx<'a>(recent: &'a HashSet<String>, busy: &'a HashSet<String>) -> Context<'a> {
        Context { today: day("2026-12-07"), hour24: true, hide_done: false, sort: Sort::Manual, recent, deleting: &NONE, busy }
    }

    fn deleting<'a>(gone: &'a HashSet<String>, none: &'a HashSet<String>) -> Context<'a> {
        Context { today: day("2026-12-07"), hour24: true, hide_done: false, sort: Sort::Manual, recent: none, deleting: gone, busy: none }
    }

    static NONE: std::sync::LazyLock<HashSet<String>> = std::sync::LazyLock::new(HashSet::new);

    fn titles(rows: &[Row]) -> Vec<String> {
        rows.iter().map(|row| row.title.clone()).collect()
    }

    #[test]
    fn headers_only_when_something_is_dated() {
        let none = HashSet::new();
        let flat = vec![task("a", "One", 1, None), task("b", "Two", 2, None)];
        assert_eq!(titles(&list_rows(&flat, &cx(&none, &none))), vec!["Two", "One"]);

        let dated = vec![task("a", "One", 1, None), task("b", "Two", 1, Some("2026-12-07")), task("c", "Three", 1, Some("2026-12-01"))];
        let rows = list_rows(&dated, &cx(&none, &none));
        assert_eq!(titles(&rows), vec!["OVERDUE", "Three", "TODAY", "Two", "NO DATE", "One"]);
        assert_eq!((rows[0].kind, rows[0].meta.as_str(), rows[0].tone), (Kind::Header, "1", Tone::Late));
        assert_eq!((rows[1].meta.as_str(), rows[1].tone), ("6 days late", Tone::Late));
        // "Today" isn't repeated under the TODAY header.
        assert_eq!(rows[3].meta, "");
    }

    #[test]
    fn just_completed_tasks_stay_in_place_with_undo() {
        let mut tasks = vec![task("a", "First", 1, None), task("b", "Second", 1, None)];
        tasks[1].order = 1;
        tasks[0].done = true;
        let recent: HashSet<String> = ["a".to_string()].into();
        let busy: HashSet<String> = ["a".to_string()].into();
        let rows = list_rows(&tasks, &cx(&recent, &busy));
        assert_eq!(titles(&rows), vec!["First", "Second"]);
        assert!(rows[0].done && rows[0].undoable && rows[0].busy);
        assert!(!rows[1].done);

        let none = HashSet::new();
        let later = list_rows(&tasks, &cx(&none, &none));
        assert_eq!(titles(&later), vec!["Second", "DONE", "First"]);
    }

    #[test]
    fn deleted_rows_stay_in_place_with_undo_and_leave_the_counts() {
        let none = HashSet::new();
        let tasks = vec![task("a", "First", 1, Some("2026-12-07")), task("b", "Second", 1, Some("2026-12-07"))];
        let gone: HashSet<String> = ["a".to_string()].into();
        let rows = list_rows(&tasks, &deleting(&gone, &none));
        assert_eq!(titles(&rows), vec!["TODAY", "First", "Second"]);
        assert!(rows[1].deleted && rows[1].undoable && rows[1].done);
        let counts = counts(&tasks, day("2026-12-07"), &gone);
        assert_eq!((counts.open, counts.today), (1, 1));
    }

    #[test]
    fn playful_keeps_dates_and_undo_without_group_headers() {
        let none = HashSet::new();
        let undo = HashSet::from(["a".to_string()]);
        let mut tasks = vec![
            task("a", "Recent", 1, None),
            task("b", "Due", 1, Some("2026-12-07")),
            task("c", "Complete", 1, None),
        ];
        tasks[0].done = true;
        tasks[2].done = true;
        let context = cx(&undo, &none);
        let list = playful_list(&tasks, &context);
        assert_eq!(titles(&list.open), ["Due", "Recent"]);
        assert_eq!(list.open[0].meta, "Today");
        assert!(list.open[1].undoable);
        assert_eq!(list.done_count, 1);
        assert_eq!(titles(&list.done), ["Complete"]);
        let hidden = playful_list(&tasks, &Context { hide_done: true, ..context });
        assert_eq!(hidden.done_count, 0);
        assert!(hidden.done.is_empty());
    }

    #[test]
    fn a_long_done_history_draws_only_the_latest() {
        let none = HashSet::new();
        let mut tasks: Vec<Task> = (0..5000)
            .map(|i| {
                let mut done = task(&format!("d{i}"), "Done long ago", 1, None);
                done.done = true;
                done.done_ms = Some(i);
                done
            })
            .collect();
        tasks.push(task("open", "Still open", 1, None));
        let started = std::time::Instant::now();
        let rows = list_rows(&tasks, &cx(&none, &none));
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        let list = playful_list(&tasks, &cx(&none, &none));
        assert_eq!((list.done_count, list.done.len()), (5000, DONE_SHOWN));
        assert_eq!(rows.len(), 1 + 1 + DONE_SHOWN);
        assert_eq!((rows[1].title.as_str(), rows[1].meta.as_str()), ("DONE", "5000"));
        assert_eq!(rows[2].id, "d4999", "most recent first");
    }

    #[test]
    fn focus_picks_the_pressing_task() {
        let none = HashSet::new();
        let tasks = vec![task("a", "Someday", 4, None), task("b", "Due today", 1, Some("2026-12-07"))];
        let (next, then) = focus_rows(&tasks, &cx(&none, &none), 3);
        assert_eq!(next.unwrap().title, "Due today");
        assert_eq!(titles(&then), vec!["Someday"]);
        assert!(focus_rows(&[], &cx(&none, &none), 3).0.is_none());
    }

    #[test]
    fn matrix_cells_count_everything_but_list_a_few() {
        let none = HashSet::new();
        let tasks: Vec<Task> = (0..5).map(|i| task(&i.to_string(), "Low", 1, None)).collect();
        let cells = matrix_cells(&tasks, &cx(&none, &none), 3);
        assert_eq!(cells.len(), 4);
        assert_eq!((cells[3].count, cells[3].rows.len()), (5, 3));
        assert_eq!(cells[0].count, 0);
    }

    #[test]
    fn subtitles_and_ages() {
        assert_eq!(subtitle(&Counts { open: 0, late: 0, today: 0 }), "NOTHING OPEN");
        assert_eq!(subtitle(&Counts { open: 6, late: 2, today: 1 }), "6 OPEN · 2 LATE");
        assert_eq!(subtitle(&Counts { open: 6, late: 0, today: 1 }), "6 OPEN · 1 TODAY");
        assert_eq!(age(Duration::from_secs(20)), "a minute ago");
        assert_eq!(age(Duration::from_secs(14 * 60)), "14 min ago");
        assert_eq!(age(Duration::from_secs(3 * 3600 + 5)), "3 h ago");
        assert_eq!(stale_status("Can't reach Todoist", Some(Duration::from_secs(600))), "Can't reach Todoist · showing the list from 10 min ago");
    }
}

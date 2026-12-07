// This widget's data. Dwell runs it in a sandbox: no files, no programs,
// web requests only to the hosts in widget.json's "network" (https).
// Its last value, a map, is the data: each key sets the `in property` of
// the same name in widget.slint.

// A choice the user makes in settings.json:
//   "widgets": { "custom:{{id}}": { "repo": "owner/name" } }
let repo = option("repo", "slint-ui/slint");

let releases = http_get(`https://api.github.com/repos/${repo}/releases`, #{ query: #{ per_page: 30 } });

// What the manifest's map can't do: sort, filter, decide.
let items = [];
for release in sorted_by_desc(releases, "published_at") {
    if release.draft || release.prerelease {
        continue;
    }
    let title = release.name;
    if title == () || title == "" {
        title = release.tag_name;
    }
    items.push(#{
        lead: release.tag_name,
        text: title,
        meta: format_ago(release.published_at),
        tone: if items.is_empty() { 1 } else { 0 },
        url: release.html_url,
    });
}
// Only what a tile can show.
items = take(items, 10);
log(`${releases.len()} releases, ${items.len()} shown`);

#{
    subtitle: `${repo} · ${items.len()} releases`,
    items: items,
}

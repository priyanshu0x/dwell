// The Hacker News front page from Algolia's public HN API, without the
// stories hidden with HIDE. Dwell runs this in its sandbox; it can reach
// only hn.algolia.com (widget.json's "network").

// HIDE: widget.slint calls Dwell.run("hide", story.id), and the manifest's
// "hide" action calls this function with that id.
fn hide(id) {
    if id == "" || id.len() > 12 {
        throw `not a story id: ${id}`;
    }
    let hidden = store_get("hidden", []);
    if !hidden.contains(id) {
        hidden.push(id);
        // The front page shows 30 stories; the newest 500 ids are plenty.
        if hidden.len() > 500 {
            hidden = hidden.extract(hidden.len() - 500);
        }
        store_set("hidden", hidden);
    }
}

let reply = http_get("https://hn.algolia.com/api/v1/search", #{ query: #{ tags: "front_page", hitsPerPage: 30 } });
let hidden = store_get("hidden", []);

let stories = [];
for hit in reply.hits {
    if hidden.contains(hit.objectID) {
        continue;
    }
    stories.push(#{
        id: hit.objectID,
        title: hit.title,
        points: hit.points ?? 0,
        comments: hit.num_comments ?? 0,
        age: format_age(hit.created_at_i),
        url: hit.url ?? "",
    });
}

#{
    subtitle: `front page · ${stories.len()} stories`,
    stories: take(stories, 20),
}

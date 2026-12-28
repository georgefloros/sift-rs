use serde_json::{json, Value};
use sift_rs::strict::Filter;

fn yes(query: Value, doc: Value) {
    assert!(Filter::parse(&query).unwrap().matches(&doc), "{query} should match {doc}");
}

fn no(query: Value, doc: Value) {
    assert!(!Filter::parse(&query).unwrap().matches(&doc), "{query} should not match {doc}");
}

#[test]
fn everything_at_one_level_must_match() {
    let q = json!({"$and": [{"a": 1}, {"b": 2}], "$or": [{"c": 3}, {"d": 4}], "e": 5});
    yes(q.clone(), json!({"a": 1, "b": 2, "d": 4, "e": 5}));
    no(q.clone(), json!({"a": 9, "b": 2, "c": 3, "e": 5}));
    no(q.clone(), json!({"a": 1, "b": 2, "e": 5}));
    no(q, json!({"a": 1, "b": 2, "c": 3}));
    yes(json!({}), json!({"a": 1}));
}

#[test]
fn groups_nest() {
    let q = json!({"$or": [
        {"$and": [{"a": 1}, {"$nor": [{"b": 1}, {"b": 2}]}]},
        {"$and": [{"a": 2}, {"$or": [{"b": 1}, {"c.d": {"$gt": 5}}]}]},
    ]});
    yes(q.clone(), json!({"a": 1, "b": 3}));
    no(q.clone(), json!({"a": 1, "b": 2}));
    yes(q.clone(), json!({"a": 2, "b": 9, "c": {"d": 6}}));
    no(q, json!({"a": 2, "b": 9, "c": {"d": 5}}));
}

#[test]
fn types_are_not_mixed() {
    no(json!({"id": 12}), json!({"id": "12"}));
    no(json!({"id": "12"}), json!({"id": "012"}));
    no(json!({"id": {"$gt": 5}}), json!({"id": "12"}));
    yes(json!({"id": 12.0}), json!({"id": 12}));
    yes(json!({"id": {"$gt": 9007199254740992_i64}}), json!({"id": 9007199254740993_i64}));
}

#[test]
fn missing_fields() {
    for doc in [json!({}), json!({"a": {}}), json!({"a": 1})] {
        yes(json!({"a.b": {"$exists": false}}), doc.clone());
        yes(json!({"a.b": {"$ne": 1}}), doc.clone());
        yes(json!({"a.b": {"$nin": [1, 2]}}), doc.clone());
        yes(json!({"a.b": {"$not": {"$gt": 1}}}), doc.clone());
        yes(json!({"a.b": null}), doc.clone());
        no(json!({"a.b": {"$exists": true}}), doc.clone());
        no(json!({"a.b": {"$ne": null}}), doc);
    }
    yes(json!({"a.b": {"$exists": true}}), json!({"a": {"b": null}}));
}

#[test]
fn arrays_match_with_an_element() {
    let doc = json!({"tags": ["x", "y"], "items": [{"n": 1, "ok": true}, {"n": 7, "ok": false}]});
    yes(json!({"tags": "x"}), doc.clone());
    yes(json!({"tags": ["x", "y"]}), doc.clone());
    no(json!({"tags": {"$ne": "x"}}), doc.clone());
    no(json!({"items.n": {"$ne": 1}}), doc.clone());
    yes(json!({"items.n": {"$gt": 5}}), doc.clone());
    yes(json!({"items.1.n": 7}), doc.clone());
    yes(json!({"tags": {"$all": ["y", "x"], "$size": 2}}), doc.clone());
    yes(json!({"items": {"$elemMatch": {"n": {"$gt": 5}, "ok": false}}}), doc.clone());
    no(json!({"items": {"$elemMatch": {"n": {"$gt": 5}, "ok": true}}}), doc.clone());
    yes(json!({"tags": {"$elemMatch": {"$gt": "x"}}}), doc);
}

#[test]
fn text_time_and_numbers() {
    yes(json!({"t": {"$regex": "^time.*OUT$", "$options": "i"}}), json!({"t": "Time is out"}));
    no(json!({"t": {"$regex": "timeout"}}), json!({"t": "Timeout"}));
    yes(json!({"t": {"$not": {"$regex": "timeout"}}}), json!({"t": "ok"}));
    yes(json!({"at": {"$gt": "2026-12-28T10:00:00+02:00", "$lt": "2026-12-28T09:00:00Z"}}), json!({"at": "2026-12-28T08:30:00Z"}));
    yes(json!({"n": {"$mod": [4, 1]}}), json!({"n": 9}));
    yes(json!({"n": {"$type": ["string", "int"]}}), json!({"n": 9}));
    no(json!({"n": {"$type": "double"}}), json!({"n": 9}));
}

#[test]
fn mistakes_are_found_when_the_query_is_parsed() {
    for (q, says) in [
        (json!([1]), "a query is an object"),
        (json!({"$or": [{"a": {"$foo": 1}}]}), "a: unknown operator $foo"),
        (json!({"$or": []}), "$or needs at least one query"),
        (json!({"$or": {"a": 1}}), "$or needs an array"),
        (json!({"$not": {"a": 1}}), "use $nor"),
        (json!({"$where": "true"}), "does not run code"),
        (json!({"a": {"$where": "true"}}), "does not run code"),
        (json!({"a": {"$gt": 1, "b": 2}}), "write \"a.b\""),
        (json!({"a": {"$options": "i"}}), "$options needs $regex"),
        (json!({"a": {"$regex": "x", "$options": "g"}}), "i, m, s and x"),
        (json!({"a": {"$regex": "("}}), "a: $regex"),
        (json!({"a": {"$not": 1}}), "use $ne"),
        (json!({"a": {"$mod": [0, 1]}}), "not 0"),
        (json!({"a": {"$type": "date"}}), "$type needs one of"),
    ] {
        let e = Filter::parse(&q).unwrap_err().to_string();
        assert!(e.contains(says), "{q}: {e}");
    }
}

#[test]
fn lenient_queries_know_missing_fields_and_options() {
    use sift_rs::sift;
    assert!(sift(&json!({"a.b": {"$exists": false}}), &json!({"a": 1})).unwrap());
    assert!(sift(&json!({"a.b": {"$ne": 1}}), &json!({})).unwrap());
    assert!(!sift(&json!({"a.b": {"$ne": 1}}), &json!({"a": {"b": 1}})).unwrap());
    assert!(sift(&json!({"t": {"$regex": "TIMEOUT", "$options": "i"}}), &json!({"t": "timeout"})).unwrap());
    assert!(sift(&json!({"t": {"$options": "i"}}), &json!({"t": "timeout"})).is_err());
}

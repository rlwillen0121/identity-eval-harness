//! Built-in reference scripts page the way a candidate has to.
//!
//! A reference script is planned before any result is known, so it cannot name a
//! continuation cursor. [`ReferencePager`] interleaves the planned turns with the
//! continuation turns a candidate would issue: a query page that reports
//! `next_cursor` is continued with that cursor once no planned import remains
//! ahead, or restarted without a cursor when a later import has made the cursor
//! stale. An action the workbench defers is re-issued first in the next turn.
//! Nothing is read that the ordinary paged query does not return, and every turn
//! still counts against the ordinary turn and byte limits.
use serde_json::{Value, json};
use std::collections::VecDeque;

/// Two full action results always fit one turn's output cap, so a continuation
/// turn is never deferred.
pub const CONTINUATIONS_PER_TURN: usize = 2;

#[derive(Clone, Debug, Default)]
pub struct ReferencePager {
    planned: VecDeque<Vec<Value>>,
    /// Queries with pages still to read: arguments without a cursor, and the live
    /// cursor. `None` restarts the query from its first page.
    open: Vec<(Value, Option<String>)>,
    /// Deferred actions to re-issue first, unchanged.
    reissue: Option<Vec<Value>>,
    /// The turn last returned by [`ReferencePager::next_turn`], and whether it was a
    /// continuation turn.
    issued: Option<(Vec<Value>, bool)>,
}

impl ReferencePager {
    pub fn new(planned: impl IntoIterator<Item = Vec<Value>>) -> Self {
        Self {
            planned: planned.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Whether the next turn would continue an open query rather than run a
    /// planned or re-issued turn.
    pub fn continuing(&self) -> bool {
        let imports_ahead = self
            .planned
            .front()
            .is_some_and(|turn| turn.iter().any(|action| action["action"] == "aggregate"));
        self.reissue.is_none() && !self.open.is_empty() && !imports_ahead
    }

    /// Whether a query still has pages that were offered and not yet read.
    pub fn pages_unread(&self) -> bool {
        !self.open.is_empty()
    }

    /// The next turn's actions, or `None` once every planned turn has run and every
    /// offered page has been read.
    pub fn next_turn(&mut self) -> Option<Vec<Value>> {
        let continuing = self.continuing();
        let actions = if let Some(actions) = self.reissue.take() {
            actions
        } else if continuing {
            self.open
                .iter()
                .take(CONTINUATIONS_PER_TURN)
                .map(|(arguments, cursor)| {
                    let mut arguments = arguments.clone();
                    arguments["cursor"] = json!(cursor);
                    json!({"action":"query","arguments":arguments})
                })
                .collect()
        } else {
            self.planned.pop_front()?
        };
        self.issued = Some((actions.clone(), continuing));
        Some(actions)
    }

    /// Record the results of the turn last returned by [`ReferencePager::next_turn`].
    /// Returns `false` when an action failed; a deferred action is not a failure.
    pub fn observe(&mut self, results: &[Value]) -> bool {
        let Some((actions, continuing)) = self.issued.take() else {
            return false;
        };
        let mut good = results.len() == actions.len();
        let mut deferred = Vec::new();
        let (mut again, mut unfinished) = (Vec::new(), Vec::new());
        for (index, (action, outcome)) in actions.iter().zip(results).enumerate() {
            let next = outcome["data"]["next_cursor"].as_str().map(str::to_owned);
            match outcome["status"].as_str() {
                Some("OK") if continuing => {
                    if next.is_some() {
                        unfinished.push((self.open[index].0.clone(), next));
                    }
                }
                Some("DEFERRED") if continuing => again.push(self.open[index].clone()),
                Some("OK") if action["action"] == "aggregate" => {
                    // An import changes the index, which invalidates earlier cursors.
                    self.open.iter_mut().for_each(|(_, cursor)| *cursor = None);
                }
                Some("OK") if action["action"] == "query" && next.is_some() => {
                    let mut arguments = action["arguments"].clone();
                    if let Some(map) = arguments.as_object_mut() {
                        map.remove("cursor");
                    }
                    self.open.push((arguments, next));
                }
                Some("OK") => {}
                Some("DEFERRED") => deferred.push(action.clone()),
                _ => good = false,
            }
        }
        if continuing {
            // A deferred continuation is re-issued unchanged at the head of the next turn.
            let read = actions.len().min(self.open.len());
            again.extend(unfinished);
            again.extend(self.open.drain(..).skip(read));
            self.open = again;
        }
        if !deferred.is_empty() {
            self.reissue = Some(deferred);
        }
        good
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(collection: &str, cursor: Option<&str>) -> Value {
        json!({"action":"query","status":"OK","data":{"records":[{"id":collection}],"next_cursor":cursor}})
    }
    fn ok(action: &str) -> Value {
        json!({"action":action,"status":"OK","data":{}})
    }

    #[test]
    fn a_first_page_with_a_cursor_is_continued_before_the_next_planned_edit() {
        let mut pager = ReferencePager::new([
            vec![
                json!({"action":"aggregate","arguments":{"binding_id":"bindings/workforce"}}),
                json!({"action":"query","arguments":{"collection":"workforce"}}),
            ],
            vec![json!({"action":"stage","arguments":{"id":"workforce/rules"}})],
        ]);
        pager.next_turn().unwrap();
        assert!(pager.observe(&[ok("aggregate"), query("workforce", Some("c1"))]));
        // The stage would make the cursor stale, so the continuation runs first.
        assert_eq!(
            pager.next_turn().unwrap(),
            vec![json!({"action":"query","arguments":{"collection":"workforce","cursor":"c1"}})]
        );
        assert!(pager.observe(&[query("workforce", Some("c2"))]));
        assert_eq!(
            pager.next_turn().unwrap()[0]["arguments"]["cursor"],
            json!("c2")
        );
        assert!(pager.observe(&[query("workforce", None)]));
        assert!(!pager.pages_unread());
        assert_eq!(pager.next_turn().unwrap()[0]["action"], "stage");
        assert!(pager.observe(&[ok("stage")]));
        assert_eq!(pager.next_turn(), None);
    }

    #[test]
    fn a_later_import_restarts_a_query_and_deferred_actions_are_reissued_first() {
        let mut pager = ReferencePager::new([
            vec![
                json!({"action":"aggregate","arguments":{"binding_id":"bindings/a"}}),
                json!({"action":"query","arguments":{"collection":"a"}}),
                json!({"action":"aggregate","arguments":{"binding_id":"bindings/b"}}),
                json!({"action":"query","arguments":{"collection":"b"}}),
            ],
            vec![json!({"action":"validate","arguments":{}})],
        ]);
        pager.next_turn().unwrap();
        let deferred = json!({"status":"DEFERRED","reason":"TURN_OUTPUT_CAP"});
        assert!(pager.observe(&[
            ok("aggregate"),
            query("a", Some("a1")),
            ok("aggregate"),
            deferred.clone()
        ]));
        // The deferred query is re-issued alone and first.
        assert_eq!(
            pager.next_turn().unwrap(),
            vec![json!({"action":"query","arguments":{"collection":"b"}})]
        );
        assert!(pager.observe(&[query("b", None)]));
        // The import of `b` made `a`'s cursor stale: it restarts without one.
        let restart = pager.next_turn().unwrap();
        assert_eq!(restart.len(), 1);
        assert!(restart[0]["arguments"]["cursor"].is_null());
        assert!(pager.observe(&[query("a", Some("a2"))]));
        assert_eq!(
            pager.next_turn().unwrap()[0]["arguments"]["cursor"],
            json!("a2")
        );
        // A deferred continuation stays open and is re-issued unchanged.
        assert!(pager.observe(&[deferred]));
        assert_eq!(
            pager.next_turn().unwrap()[0]["arguments"]["cursor"],
            json!("a2")
        );
        assert!(pager.observe(&[query("a", None)]));
        assert_eq!(pager.next_turn().unwrap()[0]["action"], "validate");
        assert!(!pager.observe(&[json!({"action":"validate","status":"ERROR"})]));
        assert_eq!(pager.next_turn(), None);
    }
}

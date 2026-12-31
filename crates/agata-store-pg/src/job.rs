//! Jobs: acquiring them for a node, and what happens to them when they do not succeed
//! (ADR-0066).
//!
//! **Acquiring waits for no lock.** The other statements change one row that the node
//! has a lease on, so they wait at most for a statement as short as themselves. A command
//! locks its instance, and then its job ([`hold`]).
//!
//! Due times and leases are set and compared with the clock of the database.

use std::cmp::{Ordering, Reverse};
use std::time::Duration;

use jiff::Timestamp;
use jiff_sqlx::ToSqlx;
use sqlx::postgres::{PgConnection, PgRow};
use sqlx::types::Uuid;
use sqlx::{FromRow, Row};

use crate::read::optional_time;

/// The condition of a job that waits for a node, besides its due time and its lost
/// leases. The indexes `job_due`, `job_priority` and `job_suspect` have it, too.
macro_rules! waiting {
    () => {
        "lock_expires_at IS NULL AND NOT suspended AND retries > 0"
    };
}

/// The condition of the index `job_priority`. It means the same as that of `job_due`, but
/// only one of the two indexes fits to a statement.
macro_rules! by_priority {
    () => {
        concat!(waiting!(), " AND coalesce(lost_leases = 0, false)")
    };
}

/// How many due jobs one part of a statement reads at once, from the first one on, and
/// again from where the last statement has stopped. So an instance or a definition with
/// many more jobs than this does not hide the others.
macro_rules! window {
    () => {
        "200"
    };
}

/// How many priorities one part of a statement looks through at once. Some may have only
/// jobs of the future.
macro_rules! most_priorities {
    () => {
        "100"
    };
}

/// Of so many jobs that a node acquires, one is that which has waited longest, whatever
/// its priority (ADR-0075).
macro_rules! every {
    () => {
        "10"
    };
}

/// See `every!`.
pub const EVERY: i64 = 10;

/// The first time that PostgreSQL has, except for `-infinity`, which `jiff` does not know.
/// It stands for that in a [`Place`].
macro_rules! earliest {
    () => {
        "'4714-11-24 00:00:00+00 BC'::timestamptz"
    };
}

/// See `earliest!`.
const EARLIEST: Timestamp = Timestamp::constant(-210_866_803_200, 0);

/// The due time of a [`Place`] that is a parameter.
macro_rules! due_of_place {
    ($parameter:literal) => {
        concat!(
            "coalesce(nullif(",
            $parameter,
            "::timestamptz, ",
            earliest!(),
            "), '-infinity')"
        )
    };
}

/// A step of a recursive query `$tier`: the next lower priority that has any job.
macro_rules! next_priority {
    ($tier:literal) => {
        concat!(
            "SELECT p.priority, '-infinity'::timestamptz,
                    '00000000-0000-0000-0000-000000000000'::uuid, t.n + 1
             FROM ",
            $tier,
            " t CROSS JOIN LATERAL (
                 SELECT priority FROM job WHERE priority < t.priority AND ",
            by_priority!(),
            "    ORDER BY priority DESC LIMIT 1
             ) p WHERE t.n < ",
            most_priorities!()
        )
    };
}

/// A window of due jobs: those of the first priority of `$tier`, then those of the next.
/// Of each priority, only those behind the place in `$tier`.
macro_rules! jobs_of_priorities {
    ($tier:literal) => {
        concat!(
            "SELECT j.* FROM ",
            $tier,
            " t CROSS JOIN LATERAL (
                 SELECT id, priority, due_at, process_instance_id, definition_id, kind,
                        compiled_format
                 FROM job
                 WHERE priority = t.priority AND (due_at, id) > (t.due_at, t.id)
                     AND due_at <= now() AND ",
            by_priority!(),
            "    ORDER BY due_at, id LIMIT ",
            window!(),
            ") j LIMIT ",
            window!()
        )
    };
}

/// Where a window of [`jobs_of_priorities`] has stopped: at its last job, or if it is not
/// full, behind all due jobs of the last priority. `is_last`: no due job is behind it.
macro_rules! end_of_priorities {
    ($tier:literal, $jobs:literal) => {
        concat!(
            "SELECT * FROM (SELECT priority, due_at, id, false AS is_last FROM ",
            $jobs,
            "    ORDER BY priority, due_at DESC, id DESC LIMIT 1) l
             WHERE (SELECT count(*) FROM ",
            $jobs,
            ") >= ",
            window!(),
            "
             UNION ALL
             SELECT * FROM (SELECT priority, now(), 'ffffffff-ffff-ffff-ffff-ffffffffffff'::uuid,
                     n < ",
            most_priorities!(),
            " FROM ",
            $tier,
            " ORDER BY n DESC LIMIT 1) l
             WHERE (SELECT count(*) FROM ",
            $jobs,
            ") < ",
            window!()
        )
    };
}

/// The same for a window of the oldest jobs, which begins behind the place in `$start`.
macro_rules! end_of_old {
    ($start:expr, $jobs:literal) => {
        concat!(
            "SELECT due_at, id, (SELECT count(*) FROM ",
            $jobs,
            ") < ",
            window!(),
            " AS is_last
             FROM (SELECT due_at, id FROM ",
            $jobs,
            " UNION ALL ",
            $start,
            ") all_places ORDER BY due_at DESC, id DESC LIMIT 1"
        )
    };
}

/// Whether one of the jobs that this statement acquires is the one that has waited longest.
macro_rules! is_time {
    () => {
        concat!("$15::bigint + $3 >= ", every!())
    };
}

/// Whether the statement reads the oldest jobs: also if it has found no other one.
macro_rules! reads_old {
    () => {
        concat!("(", is_time!(), " OR NOT EXISTS (SELECT FROM seen))")
    };
}

/// What the two windows `$one` and `$two` have found that this node could run. In the
/// second one, only what fits to `$also`.
macro_rules! seen {
    ($one:literal, $two:literal, $also:literal) => {
        concat!(
            "SELECT * FROM (SELECT *, 1 AS part FROM ",
            $one,
            " UNION ALL SELECT *, 2 FROM ",
            $two,
            " WHERE ",
            $also,
            ") windows
             WHERE kind = ANY($4) AND compiled_format <= $5 AND process_instance_id IS NOT NULL
                 AND NOT process_instance_id = ANY($8)"
        )
    };
}

/// The highest priority of the jobs in `$seen` whose instances got no lease, for each of
/// the two windows.
macro_rules! left {
    ($seen:literal) => {
        concat!(
            "SELECT max(priority) FILTER (WHERE part = 1) AS first,
                    max(priority) FILTER (WHERE part = 2) AS second
             FROM ",
            $seen,
            " WHERE process_instance_id NOT IN (SELECT process_instance_id FROM acquired)"
        )
    };
}

/// After so many lost leases, a job is not handed out again: the first one next to
/// other jobs, and three alone.
macro_rules! most_lost {
    () => {
        "4"
    };
}

/// The code of the error of a job that has lost too many leases.
pub const LEASE_LOST: &str = "lease-lost";

/// The statement of [`acquire`]; public only for tests of its plan.
///
/// It reads two windows of due jobs in the order of their priorities, from the places in
/// [`Pass`]. No index has the due jobs of all priorities in this order, so it goes from
/// one priority to the next and reads the due jobs of each. It takes the first job of
/// each instance, and among those of the same priority, it goes through the definitions
/// in turns. The jobs that the node runs already count as turns of their definitions, and
/// among equals comes first whose last turn was longest ago. What others are acquiring is
/// skipped.
///
/// Every tenth job is the one that has waited longest. Only if it is time for one, or if
/// the two windows have nothing that can run, two more are read: the oldest jobs, by
/// places of their own. They can also fill the places that are left.
///
/// A connection can keep a plan from when the table was empty. So the statement leaves
/// only one way to read: it looks up each job of the list by its ID (`LATERAL`, `ANY`),
/// and never compares the list with a table. A condition in `coalesce` keeps out indexes
/// that would fit to it, but not to the rest.
#[doc(hidden)]
pub const ACQUIRE: &str = concat!(
    "WITH RECURSIVE first_tier (priority, due_at, id, n) AS (
         SELECT $16::integer, ",
    due_of_place!("$17"),
    ", $18::uuid, 1
         UNION ALL ",
    next_priority!("first_tier"),
    "), first AS MATERIALIZED (",
    jobs_of_priorities!("first_tier"),
    "), end_of_first AS MATERIALIZED (",
    end_of_priorities!("first_tier", "first"),
    "), start AS MATERIALIZED (
         SELECT * FROM (
             SELECT priority, due_at, id FROM end_of_first WHERE $19::boolean
             UNION ALL SELECT $12::integer, ",
    due_of_place!("$6"),
    ", $7::uuid
         ) places ORDER BY priority, due_at DESC, id DESC LIMIT 1
     ), further_tier (priority, due_at, id, n) AS (
         SELECT priority, due_at, id, 1 FROM start
         UNION ALL ",
    next_priority!("further_tier"),
    "), further AS MATERIALIZED (",
    jobs_of_priorities!("further_tier"),
    "), end_of_further AS MATERIALIZED (",
    end_of_priorities!("further_tier", "further"),
    "), seen AS MATERIALIZED (",
    seen!("first", "further", "priority >= $20::integer"),
    "), oldest AS MATERIALIZED (
         SELECT id, priority, due_at, process_instance_id, definition_id, kind, compiled_format
         FROM job
         WHERE ",
    reads_old!(),
    "        AND (due_at, id) > (",
    due_of_place!("$21"),
    ", $22::uuid) AND due_at <= now() AND lost_leases = 0 AND ",
    waiting!(),
    "    ORDER BY due_at, id LIMIT ",
    window!(),
    "), end_of_oldest AS MATERIALIZED (",
    end_of_old!(
        concat!("SELECT ", due_of_place!("$21"), ", $22::uuid"),
        "oldest"
    ),
    "), start_of_old AS MATERIALIZED (
         SELECT * FROM (
             SELECT due_at, id FROM end_of_oldest WHERE $23::boolean
             UNION ALL SELECT ",
    due_of_place!("$13"),
    ", $14::uuid
         ) places WHERE ",
    reads_old!(),
    "    ORDER BY due_at DESC, id DESC LIMIT 1
     ), further_old AS MATERIALIZED (
         SELECT f.* FROM start_of_old s CROSS JOIN LATERAL (
             SELECT id, priority, due_at, process_instance_id, definition_id, kind,
                    compiled_format
             FROM job
             WHERE (due_at, id) > (s.due_at, s.id) AND due_at <= now() AND lost_leases = 0 AND ",
    waiting!(),
    "        ORDER BY due_at, id LIMIT ",
    window!(),
    "    ) f
     ), end_of_further_old AS MATERIALIZED (",
    end_of_old!("SELECT due_at, id FROM start_of_old", "further_old"),
    "), seen_old AS MATERIALIZED (",
    seen!("oldest", "further_old", "true"),
    "), waited AS MATERIALIZED (
         SELECT id, process_instance_id, row_number() OVER (ORDER BY due_at, id) AS place
         FROM (
             SELECT DISTINCT ON (process_instance_id) id, due_at, process_instance_id
             FROM (SELECT * FROM seen_old UNION ALL SELECT * FROM seen) every_one
             WHERE ",
    is_time!(),
    "        ORDER BY process_instance_id, due_at, id
         ) o ORDER BY due_at, id LIMIT ($15::bigint + $3) / ",
    every!(),
    "), runnable AS (
         SELECT DISTINCT ON (process_instance_id) id, priority, due_at, definition_id
         FROM (SELECT * FROM seen UNION ALL SELECT * FROM seen_old) every_one
         WHERE process_instance_id NOT IN (SELECT process_instance_id FROM waited)
         ORDER BY process_instance_id, priority DESC, due_at, id
     ), ordered AS MATERIALIZED (
         SELECT id, row_number() OVER (ORDER BY priority DESC, turn, last, due_at, id) AS place
         FROM (
             SELECT id, priority, due_at, max(last) OVER of_definition AS last,
                    max(running) OVER of_definition
                    + count(id) OVER (of_definition ORDER BY priority DESC, due_at, id) AS turn
             FROM (
                 SELECT id, priority, due_at, definition_id, 0::bigint AS running,
                        0::bigint AS last
                 FROM runnable
                 UNION ALL
                 SELECT NULL, NULL, NULL, definition_id, running, last
                 FROM unnest($9::uuid[], $10::bigint[], $11::bigint[])
                     AS t (definition_id, running, last)
             ) r
             WINDOW of_definition AS (PARTITION BY definition_id)
         ) counted
         WHERE id IS NOT NULL
     ), free AS MATERIALIZED (
         SELECT j.id FROM (
             SELECT id FROM (
                 SELECT id, place * ",
    every!(),
    " - $15::bigint AS place, false AS is_next FROM waited
                 UNION ALL
                 SELECT id, place + ($15::bigint + place - 1) / (",
    every!(),
    " - 1), true FROM ordered
             ) both_orders ORDER BY place, is_next
         ) o
         CROSS JOIN LATERAL (
             SELECT id FROM job
             WHERE id = o.id AND coalesce(due_at <= now() AND lost_leases = 0
                 AND lock_expires_at IS NULL AND NOT suspended AND retries > 0, false)
             LIMIT 1 FOR UPDATE SKIP LOCKED
         ) j LIMIT $3
     ), acquired AS (
         UPDATE job j SET lock_owner = $1,
             lock_expires_at = clock_timestamp() + $2 * interval '1 millisecond'
         WHERE j.id = ANY(ARRAY(SELECT id FROM free))
         RETURNING j.id, j.process_instance_id, j.definition_id, j.kind, j.retries,
             j.retry_policy, j.repeat IS NOT NULL AS has_cycle
     ), left_by_priority AS (",
    left!("seen"),
    "), left_of_old AS (",
    left!("seen_old"),
    ")
     SELECT a.*, a.id IN (SELECT id FROM waited) AS has_waited,
            e1.priority AS end_1_priority, greatest(e1.due_at, ",
    earliest!(),
    ") AS end_1_at, e1.id AS end_1_id, e1.is_last AS is_last_1, l.first AS left_1,
            e2.priority AS end_2_priority, greatest(e2.due_at, ",
    earliest!(),
    ") AS end_2_at, e2.id AS end_2_id, e2.is_last AS is_last_2, l.second AS left_2,
            ",
    reads_old!(),
    " AS reads_old,
            2147483647 AS end_3_priority, greatest(e3.due_at, ",
    earliest!(),
    ") AS end_3_at, e3.id AS end_3_id, e3.is_last AS is_last_3, o.first AS left_3,
            2147483647 AS end_4_priority, greatest(e4.due_at, ",
    earliest!(),
    ") AS end_4_at, e4.id AS end_4_id, e4.is_last AS is_last_4, o.second AS left_4,
            (SELECT count(*) FROM ordered) + (SELECT count(*) FROM waited) AS runnable,
            EXISTS (SELECT FROM job WHERE due_at <= now() AND lost_leases > 0
                AND kind = ANY($4) AND compiled_format <= $5
                AND coalesce(process_instance_id IS NOT NULL, false) AND ",
    waiting!(),
    "    ) AS suspects,
            (SELECT (extract(epoch FROM least(
                 (SELECT due_at FROM job
                  WHERE due_at > now() AND due_at < 'infinity' AND lost_leases = 0 AND ",
    waiting!(),
    "             ORDER BY due_at LIMIT 1),
                 (SELECT due_at FROM job
                  WHERE due_at > now() AND due_at < 'infinity' AND lost_leases > 0 AND ",
    waiting!(),
    "             ORDER BY due_at LIMIT 1)) - now()) * 1000)::bigint) AS next_ms
     FROM left_by_priority l CROSS JOIN left_of_old o
         LEFT JOIN end_of_first e1 ON true LEFT JOIN end_of_further e2 ON true
         LEFT JOIN end_of_oldest e3 ON true LEFT JOIN end_of_further_old e4 ON true
         LEFT JOIN acquired a ON true"
);

/// What a node works on already.
#[derive(Debug, Clone, Copy, Default)]
pub struct Taken<'a> {
    /// It takes no jobs of these instances.
    pub instances: &'a [Uuid],
    /// At most one for each definition.
    pub turns: &'a [Turns],
    /// How many jobs it has acquired since the last one that had waited longest, less than
    /// [`EVERY`]. See [`Found::since_oldest`].
    pub since_oldest: i64,
}

/// The turns that a definition had at a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Turns {
    pub definition: Uuid,
    /// How many jobs of it run. Each one is a turn.
    pub running: i64,
    /// When it had its last turn, as a number that grows with each turn of the node. It is
    /// more than 0, which stands for a definition that the node does not know.
    pub last: i64,
}

/// Which jobs a node can run, and how.
#[derive(Debug, Clone, Copy)]
pub struct Terms<'a> {
    /// Names the lease. Every acquisition has another one, so a node never takes a new
    /// lease for its old one.
    pub token: &'a str,
    pub lease_ms: i64,
    pub kinds: &'a [&'a str],
    /// The highest format of definitions that the node reads.
    pub format: i16,
}

/// A job that this node has a lease on.
///
/// No `Debug`: the retry cycle can come from a variable.
#[derive(Clone, FromRow)]
pub struct Acquired {
    pub id: Uuid,
    /// Of a job that starts an instance, only a key; see [`schedule`](crate::schedule).
    #[sqlx(rename = "process_instance_id")]
    pub instance: Uuid,
    #[sqlx(rename = "definition_id")]
    pub definition: Option<Uuid>,
    /// One of [`Terms::kinds`].
    pub kind: String,
    /// With the attempt that begins now.
    pub retries: i32,
    pub retry_policy: Option<String>,
    /// It still has to write the job of the next repetition.
    pub has_cycle: bool,
}

/// Where the next [`acquire`] goes on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cursor {
    /// Among all jobs, by priority.
    pub next: Pass,
    /// Among all jobs, by their due time alone.
    pub oldest: Pass,
}

impl Cursor {
    /// Whether the next look does not begin with the first priority.
    pub fn is_inside(&self) -> bool {
        self.next.is_inside()
    }
}

/// A way through jobs in their order, from the first one on.
///
/// Each look reads two windows. The first one begins at a place that stays as long as a
/// job behind it can run, so nothing overtakes it. The second one alternates: it looks for
/// jobs that have come or can run again in front of this place, and it goes on behind the
/// first window. As long as jobs of a priority are left, it stays in this priority and
/// only finds more definitions, which take turns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pass {
    /// Where the first window begins. When the node was there, no job in front of it
    /// could run.
    from: Place,
    /// Where the second window goes on in front of `from`.
    ahead: Place,
    /// Where it goes on behind the first window, and the priority of the jobs that it has
    /// left out. If there is none, it follows the first window.
    behind: Option<(Place, i32)>,
    /// Whether the next second window is in front of `from`.
    is_ahead: bool,
}

/// What a look has found in one window.
#[derive(Debug, Clone, Copy, Default)]
struct Window {
    /// Where it has stopped, if there can be more jobs behind it.
    end: Option<Place>,
    /// The highest priority of its jobs that could run, but had no place.
    left: Option<i32>,
}

impl Pass {
    fn is_inside(&self) -> bool {
        self.from != Place::default()
    }

    /// Where the second window begins, or if it is not in front of the first one, before
    /// which place it does not begin.
    fn second(&self) -> Place {
        match self.behind {
            _ if self.is_ahead => self.ahead,
            Some((place, _)) => place,
            None => Place::default(),
        }
    }

    /// The lowest priority of the second window: no job may overtake those between the
    /// two windows.
    fn least(&self) -> i32 {
        match self.behind {
            Some((_, priority)) if !self.is_ahead => priority,
            _ => i32::MIN,
        }
    }

    /// The way after a look. It begins again at the first job if no job behind it can run.
    /// `has_turns`: definitions take turns among equal priorities.
    fn after(self, first: Window, second: Window, has_turns: bool) -> Self {
        let is_ahead = self.is_ahead;
        let from = if is_ahead && second.left.is_some() {
            Some(self.ahead)
        } else if first.left.is_some() {
            Some(self.from)
        } else if is_ahead || self.behind.is_some() || second.left.is_some() {
            // Between the two windows, or in the second one, there can be some.
            first.end
        } else {
            second.end
        };
        let Some(from) = from else {
            return Self::default();
        };
        let behind = match first.left {
            Some(_) if from != self.from => None,
            Some(_) if is_ahead => self.behind,
            Some(left) if has_turns => second
                .end
                .filter(|end| end.priority >= left)
                .map(|end| (end, left)),
            _ => None,
        };
        let ahead = if is_ahead {
            second.end
        } else {
            Some(self.ahead)
        };
        Self {
            from,
            ahead: ahead.filter(|place| *place < from).unwrap_or_default(),
            behind,
            is_ahead: !is_ahead && from != Place::default(),
        }
    }
}

/// A place between two jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
    priority: i32,
    due_at: Timestamp,
    id: Uuid,
}

impl Default for Place {
    /// Before all jobs.
    fn default() -> Self {
        Self {
            priority: i32::MAX,
            due_at: EARLIEST,
            id: Uuid::nil(),
        }
    }
}

impl Ord for Place {
    fn cmp(&self, other: &Self) -> Ordering {
        let key = |place: &Self| (Reverse(place.priority), place.due_at, place.id);
        key(self).cmp(&key(other))
    }
}

impl PartialOrd for Place {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// What [`acquire`] has found.
pub struct Found {
    pub jobs: Vec<Acquired>,
    pub cursor: Cursor,
    /// Whether it has read all jobs that are due, so none is in front of the cursor.
    pub is_all: bool,
    /// Whether other jobs may be due that this node could run now.
    pub is_more: bool,
    /// Whether a job is due that has to run alone.
    pub suspects: bool,
    /// When the next job is due, in milliseconds from now.
    pub next_ms: Option<i64>,
    /// For the next [`Taken::since_oldest`].
    pub since_oldest: i64,
}

/// Leases at most `limit` jobs, at most one of each instance.
pub async fn acquire(
    connection: &mut PgConnection,
    terms: Terms<'_>,
    limit: i64,
    taken: Taken<'_>,
    cursor: Cursor,
) -> Result<Found, sqlx::Error> {
    fn column<T>(all: &[Turns], of: impl Fn(&Turns) -> T) -> Vec<T> {
        all.iter().map(of).collect()
    }
    let all = taken.turns;
    let (next, oldest) = (cursor.next, cursor.oldest);
    let rows = sqlx::query(ACQUIRE)
        .bind(terms.token)
        .bind(terms.lease_ms)
        .bind(limit)
        .bind(terms.kinds)
        .bind(terms.format)
        .bind(next.second().due_at.to_sqlx())
        .bind(next.second().id)
        .bind(taken.instances)
        .bind(column(all, |turns| turns.definition))
        .bind(column(all, |turns| turns.running))
        .bind(column(all, |turns| turns.last))
        .bind(next.second().priority)
        .bind(oldest.second().due_at.to_sqlx())
        .bind(oldest.second().id)
        .bind(taken.since_oldest)
        .bind(next.from.priority)
        .bind(next.from.due_at.to_sqlx())
        .bind(next.from.id)
        .bind(!next.is_ahead)
        .bind(next.least())
        .bind(oldest.from.due_at.to_sqlx())
        .bind(oldest.from.id)
        .bind(!oldest.is_ahead)
        .fetch_all(connection)
        .await?;
    let mut found = Found {
        jobs: Vec::new(),
        cursor,
        is_all: false,
        is_more: false,
        suspects: false,
        next_ms: None,
        since_oldest: taken.since_oldest,
    };
    for row in &rows {
        // Without any job, there is still one row.
        if row.try_get::<Option<Uuid>, _>("id")?.is_some() {
            found.jobs.push(Acquired::from_row(row)?);
            found.since_oldest += 1;
            if row.try_get("has_waited")? {
                found.since_oldest -= EVERY;
            }
        }
    }
    // If others were faster with the one that has waited longest, it is the turn of the
    // next one. With fewer jobs than free places, it came too early, but all of them run.
    found.since_oldest = found.since_oldest.clamp(0, EVERY - 1);
    let Some(row) = rows.first() else {
        return Ok(found);
    };
    // What every row says about the jobs that were not acquired. If there were enough
    // places, those that are left cannot run now.
    let acquired = i64::try_from(found.jobs.len()).unwrap_or(i64::MAX);
    let is_full = acquired >= limit;
    let window = |number| window(row, number, is_full);
    found.cursor.next = next.after(window(1)?, window(2)?, true);
    if row.try_get("reads_old")? {
        let first = window(3)?;
        found.is_all = !oldest.is_inside() && first.end.is_none();
        found.cursor.oldest = oldest.after(first, window(4)?, false);
    }
    if found.is_all {
        found.cursor = Cursor::default();
    }
    let runnable: i64 = row.try_get("runnable")?;
    found.is_more = found.cursor.is_inside() || runnable > acquired;
    found.suspects = row.try_get("suspects")?;
    found.next_ms = row.try_get("next_ms")?;
    Ok(found)
}

/// The window with this number. `is_full`: all places are taken.
fn window(row: &PgRow, number: u8, is_full: bool) -> Result<Window, sqlx::Error> {
    let column = |name: &str| format!("{name}_{number}");
    let is_last: Option<bool> = row.try_get(&*column("is_last"))?;
    let left: Option<i32> = row.try_get(&*column("left"))?;
    let end = if is_last == Some(false) {
        let due_at: jiff_sqlx::Timestamp = row.try_get(&*format!("end_{number}_at"))?;
        Some(Place {
            priority: row.try_get(&*format!("end_{number}_priority"))?,
            due_at: due_at.to_jiff(),
            id: row.try_get(&*format!("end_{number}_id"))?,
        })
    } else {
        None
    };
    Ok(Window {
        end,
        left: left.filter(|_| is_full),
    })
}

/// The statement of [`acquire_suspect`]; public only for tests of its plan. It reads a
/// window of the oldest ones and takes the one with the highest priority.
#[doc(hidden)]
pub const ACQUIRE_SUSPECT: &str = concat!(
    "WITH oldest AS MATERIALIZED (
         SELECT id, priority, due_at FROM job
         WHERE due_at <= now() AND lost_leases > 0 AND kind = ANY($3) AND compiled_format <= $4
             AND coalesce(process_instance_id IS NOT NULL, false) AND ",
    waiting!(),
    "    ORDER BY due_at, id LIMIT ",
    window!(),
    "), suspect AS MATERIALIZED (
         SELECT j.id FROM (
             SELECT id FROM oldest
             ORDER BY CASE WHEN $5 THEN 0 ELSE priority END DESC, due_at, id
         ) o
         CROSS JOIN LATERAL (
             SELECT id FROM job
             WHERE id = o.id AND coalesce(due_at <= now() AND lost_leases > 0
                 AND lock_expires_at IS NULL AND NOT suspended AND retries > 0, false)
             LIMIT 1 FOR UPDATE SKIP LOCKED
         ) j LIMIT 1
     )
     UPDATE job j SET lock_owner = $1,
         lock_expires_at = clock_timestamp() + $2 * interval '1 millisecond'
     WHERE j.id = (SELECT id FROM suspect)
     RETURNING j.id, j.process_instance_id, j.definition_id, j.kind, j.retries,
             j.retry_policy, j.repeat IS NOT NULL AS has_cycle"
);

/// Leases one job that has lost a lease before: the one with the highest priority, or if
/// `oldest`, the one that has waited longest. The node must run nothing else.
pub async fn acquire_suspect(
    connection: &mut PgConnection,
    terms: Terms<'_>,
    oldest: bool,
) -> Result<Option<Acquired>, sqlx::Error> {
    sqlx::query_as(ACQUIRE_SUSPECT)
        .bind(terms.token)
        .bind(terms.lease_ms)
        .bind(terms.kinds)
        .bind(terms.format)
        .bind(oldest)
        .fetch_optional(connection)
        .await
}

/// How many leases one [`reclaim`] ends at most.
pub const RECLAIMED_AT_ONCE: usize = 100;

macro_rules! at_once {
    () => {
        "100"
    };
}

/// Whether a job `j` that loses one more lease is stopped. One that carries a schedule goes
/// on, always alone: otherwise the schedule would end (ADR-0077 point 8). The cycle of a
/// boundary event waits for new retries (point 10).
macro_rules! is_stopped {
    () => {
        concat!(
            "j.lost_leases + 1 >= ",
            most_lost!(),
            " AND (j.repeat IS NULL OR j.kind <> 'timer_start')"
        )
    };
}

/// The statement of [`reclaim`]; public only for tests of its plan.
#[doc(hidden)]
pub const RECLAIM: &str = concat!(
    "WITH expired AS MATERIALIZED (
         SELECT id FROM job
         WHERE lock_expires_at <= now() AND kind = ANY($1) AND compiled_format <= $2
         ORDER BY lock_expires_at LIMIT ",
    at_once!(),
    "    FOR UPDATE SKIP LOCKED
     )
     UPDATE job j SET lock_owner = NULL, lock_expires_at = NULL,
         lost_leases = least(j.lost_leases, 1000000) + 1,
         retries = CASE WHEN ",
    is_stopped!(),
    " THEN 0 ELSE j.retries END,
         error_code = CASE WHEN ",
    is_stopped!(),
    " THEN $3 ELSE j.error_code END,
         last_error = CASE WHEN ",
    is_stopped!(),
    " THEN $4 ELSE j.last_error END
     WHERE j.id = ANY(ARRAY(SELECT id FROM expired))
     RETURNING j.id, j.definition_id, j.retries = 0 AS stopped,
         j.kind = 'timer_start' AS is_start"
);

/// A job whose lease has expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromRow)]
pub struct Reclaimed {
    pub id: Uuid,
    #[sqlx(rename = "definition_id")]
    pub definition: Option<Uuid>,
    /// It has lost too many leases, and nobody runs it any more.
    pub stopped: bool,
    /// It should have started an instance, see [`schedule`](crate::schedule).
    pub is_start: bool,
}

/// Ends the leases that have expired, and counts them; at most [`RECLAIMED_AT_ONCE`].
/// `error` is the text for jobs that have lost too many.
pub async fn reclaim(
    connection: &mut PgConnection,
    kinds: &[&str],
    format: i16,
    error: &str,
) -> Result<Vec<Reclaimed>, sqlx::Error> {
    sqlx::query_as(RECLAIM)
        .bind(kinds)
        .bind(format)
        .bind(LEASE_LOST)
        .bind(error)
        .fetch_all(connection)
        .await
}

/// The statement of [`release`]; public only for tests of its plan.
#[doc(hidden)]
pub const RELEASE: &str = "WITH unused AS MATERIALIZED (
         SELECT id FROM job WHERE lock_expires_at IS NOT NULL AND lock_owner = ANY($1)
         FOR UPDATE SKIP LOCKED
     )
     UPDATE job SET lock_owner = NULL, lock_expires_at = NULL
     WHERE id = ANY(ARRAY(SELECT id FROM unused))";

/// Ends the leases with these tokens, whose jobs have never started: the node has not
/// heard that it got them. They count as if they had never been. Returns how many there
/// were.
pub async fn release(connection: &mut PgConnection, tokens: &[String]) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(RELEASE)
        .bind(tokens)
        .execute(connection)
        .await?;
    Ok(done.rows_affected())
}

/// A job that [`hold`] has locked.
pub struct Held {
    /// Whether it still has the lease of this node.
    pub is_leased: bool,
    /// Only of a timer that fires again, and not if a part of it is missing.
    pub cycle: Option<DueCycle>,
}

/// What the job of the next repetition gets from the one that is due.
///
/// No `Debug`: the cycle can come from an expression.
pub struct DueCycle {
    pub cycle: String,
    /// The time from which it counts.
    pub from: Timestamp,
    pub planned_at: Timestamp,
    pub retry_policy: Option<String>,
    pub priority: i32,
}

/// Locks the row of a job until the end of the transaction, after its instance, and says
/// whether it still has the lease `token`. `None` if there is no such job, or if another
/// transaction has locked the row.
pub async fn hold(
    connection: &mut PgConnection,
    job: Uuid,
    token: &str,
) -> Result<Option<Held>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT coalesce(lock_owner = $2, false) AS is_leased, repeat,
             CASE WHEN isfinite(repeat_from) THEN repeat_from END AS repeat_from,
             CASE WHEN isfinite(planned_at) THEN planned_at END AS planned_at,
             retry_policy, priority
         FROM job WHERE id = $1 FOR UPDATE SKIP LOCKED",
    )
    .bind(job)
    .bind(token)
    .fetch_optional(connection)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let cycle: Option<String> = row.try_get("repeat")?;
    let from = optional_time(&row, "repeat_from")?;
    let planned_at = optional_time(&row, "planned_at")?;
    let cycle = match (cycle, from, planned_at) {
        (Some(cycle), Some(from), Some(planned_at)) => Some(DueCycle {
            cycle,
            from,
            planned_at,
            retry_policy: row.try_get("retry_policy")?,
            priority: row.try_get("priority")?,
        }),
        _ => None,
    };
    Ok(Some(Held {
        is_leased: row.try_get("is_leased")?,
        cycle,
    }))
}

/// From now on, a statement of this transaction that waits for a lock ends after `most`,
/// with the SQLSTATE `55P03`.
pub async fn limit_locks(connection: &mut PgConnection, most: Duration) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT set_config('lock_timeout', $1, true)")
        .bind(most.as_millis().max(1).to_string())
        .execute(connection)
        .await?;
    Ok(())
}

/// Why a job did not succeed.
///
/// No `Debug`: the text is only for those who may read the instance.
#[derive(Clone, Copy)]
pub struct Failure<'a> {
    pub code: &'a str,
    pub message: &'a str,
}

/// Ends the lease `token` after a failed attempt, which is then used up. Returns how many
/// are left, or `None` if the lease is lost.
pub async fn fail(
    connection: &mut PgConnection,
    job: Uuid,
    token: &str,
    failure: Failure<'_>,
    pause_ms: i64,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE job SET lock_owner = NULL, lock_expires_at = NULL, lost_leases = 0,
             unusable_since = NULL, put_backs = 0, retries = greatest(retries - 1, 0),
             due_at = clock_timestamp() + $5 * interval '1 millisecond',
             error_code = $3, last_error = $4
         WHERE id = $1 AND lock_owner = $2 RETURNING retries",
    )
    .bind(job)
    .bind(token)
    .bind(failure.code)
    .bind(failure.message)
    .bind(pause_ms)
    .fetch_optional(connection)
    .await
}

/// After so many times in a row, a job that was put back keeps the reason as its error,
/// and its pause doubles each time.
macro_rules! often {
    () => {
        "5"
    };
}

/// See `often!`; for the log.
pub const OFTEN: i32 = 5;

/// Ends the lease `token` without using up an attempt. The job pauses for `pause_ms`; if
/// it was put back often in a row, longer each time, up to a minute. Then it also keeps
/// the reason. Returns how often that was, or `None` if the lease is lost.
pub async fn put_back(
    connection: &mut PgConnection,
    job: Uuid,
    token: &str,
    reason: Failure<'_>,
    pause_ms: i64,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(concat!(
        "UPDATE job SET lock_owner = NULL, lock_expires_at = NULL,
             put_backs = least(put_backs, 1000000) + 1,
             due_at = clock_timestamp() + interval '1 millisecond' * least(60000,
                 $5::bigint * power(2, least(greatest(put_backs + 2 - ",
        often!(),
        ", 0), 20))),
             error_code = CASE WHEN put_backs + 1 >= ",
        often!(),
        " THEN $3 ELSE error_code END,
             last_error = CASE WHEN put_backs + 1 >= ",
        often!(),
        " THEN $4 ELSE last_error END
         WHERE id = $1 AND lock_owner = $2 RETURNING put_backs",
    ))
    .bind(job)
    .bind(token)
    .bind(reason.code)
    .bind(reason.message)
    .bind(pause_ms)
    .fetch_optional(connection)
    .await
}

/// Ends the lease `token` as if it had never been, so others can have the job at once.
/// Returns whether the job still had it.
pub async fn give_back(
    connection: &mut PgConnection,
    job: Uuid,
    token: &str,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE job SET lock_owner = NULL, lock_expires_at = NULL
         WHERE id = $1 AND lock_owner = $2",
    )
    .bind(job)
    .bind(token)
    .execute(connection)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// As [`put_back`], for a job that this node cannot run, but maybe another one. The pause
/// is as long as this has been so, from 1 s to 1 min. After a day, the job has no
/// attempts left. Returns how many there are, or `None` if the lease is lost.
pub async fn put_back_unusable(
    connection: &mut PgConnection,
    job: Uuid,
    token: &str,
    failure: Failure<'_>,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE job SET lock_owner = NULL, lock_expires_at = NULL,
             unusable_since = coalesce(unusable_since, now()), put_backs = 0,
             due_at = clock_timestamp() + least(greatest(now() - coalesce(unusable_since, now()),
                 interval '1 second'), interval '1 minute'),
             retries = CASE WHEN unusable_since < now() - interval '1 day' THEN 0
                 ELSE retries END,
             error_code = $3, last_error = $4
         WHERE id = $1 AND lock_owner = $2 RETURNING retries",
    )
    .bind(job)
    .bind(token)
    .bind(failure.code)
    .bind(failure.message)
    .fetch_optional(connection)
    .await
}

/// What [`set_retries`] has found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetRetries {
    /// With the instance of the job, if there is one already.
    Done(Option<Uuid>),
    NoSuchJob,
    /// Another transaction is working on the job.
    Busy,
    /// This node does not know its format or its kind.
    TooNew,
}

/// The statement of [`set_retries`]; public only for tests of its plan.
#[doc(hidden)]
pub const SET_RETRIES: &str = "WITH free AS MATERIALIZED (
         SELECT id FROM job
         WHERE id = $1 AND coalesce(compiled_format <= $3, true) AND coalesce(kind = ANY($4), false)
         FOR UPDATE SKIP LOCKED
     ), changed AS (
         UPDATE job SET retries = $2, due_at = greatest(planned_at, least(due_at, now())),
             lost_leases = 0, unusable_since = NULL, put_backs = 0
         WHERE id = (SELECT id FROM free)
         RETURNING CASE WHEN kind <> 'timer_start' THEN process_instance_id END AS instance
     )
     SELECT (SELECT coalesce(compiled_format <= $3, true) AND kind = ANY($4)
             FROM job WHERE id = $1),
            EXISTS (SELECT FROM changed), (SELECT instance FROM changed)";

/// Gives a job so many attempts, and makes it due now, but a timer never before its planned
/// time (ADR-0077 point 11). It is like a new job then, but keeps its last error. A lease
/// goes on.
pub async fn set_retries(
    connection: &mut PgConnection,
    job: Uuid,
    retries: i32,
    kinds: &[&str],
    format: i16,
) -> Result<SetRetries, sqlx::Error> {
    let (is_known, is_done, instance): (Option<bool>, bool, Option<Uuid>) =
        sqlx::query_as(SET_RETRIES)
            .bind(job)
            .bind(retries)
            .bind(format)
            .bind(kinds)
            .fetch_one(connection)
            .await?;
    Ok(match (is_done, is_known) {
        (true, _) => SetRetries::Done(instance),
        (false, Some(true)) => SetRetries::Busy,
        (false, Some(false)) => SetRetries::TooNew,
        (false, None) => SetRetries::NoSuchJob,
    })
}

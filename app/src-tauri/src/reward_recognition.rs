//! Background reward recognition. The worker owns its capture adapter and reads against an
//! immutable snapshot of the squad pool, catalogue and log evidence. Session changes never wait
//! for capture; shutdown joins the worker so the adapter is destroyed before revocation returns.

use std::{
    collections::BTreeSet,
    sync::{Arc, Condvar, Mutex, MutexGuard, Weak},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use warframe_acquisition::{CatalogIndex, RelicRewardIndex, RewardCatalogEntry, RewardNeedle};

use crate::{
    reward_log::RewardLogEvent,
    reward_observer::RewardObservation,
    reward_source::{CardCandidates, VisualRewardSource},
};

/// Public timing, matching the existing rates: two-second search cadence, 400ms watch
/// cadence after the cards are found, 45-minute watch lifetime, and 200ms/8s
/// log-triggered fast retries (off-thread).
#[derive(Clone, Copy, Debug)]
pub struct RecognitionTiming {
    pub interval: Duration,
    pub watch_interval: Duration,
    pub lifetime: Duration,
    pub retry_interval: Duration,
    pub retry_deadline: Duration,
}

impl RecognitionTiming {
    pub const fn live() -> Self {
        Self {
            interval: Duration::from_secs(2),
            watch_interval: Duration::from_millis(400),
            lifetime: Duration::from_secs(45 * 60),
            retry_interval: Duration::from_millis(200),
            retry_deadline: Duration::from_secs(8),
        }
    }
}

/// Consecutive routine misses before one is worth a warning.
///
/// Before cards are found the reader polls every two seconds, so fifteen uninterrupted routine
/// misses represent roughly thirty seconds without a usable reward read.
const ROUTINE_MISS_WARNING_STREAK: u32 = 15;

/// Whether this read failure deserves a warning, given how many times its reason has repeated.
///
/// Blank cards and pool misses are routine away from the reward screen, so only a sustained streak
/// warns. Other failures indicate broken capture and warn immediately. Each class warns only once
/// per uninterrupted streak.
pub(crate) fn poll_failure_is_worth_warning(reason: &str, consecutive: u32) -> bool {
    let routine = matches!(
        reason,
        "a reward card read as blank" | "reward card text did not match the relic pool"
    );
    if routine {
        consecutive == ROUTINE_MISS_WARNING_STREAK
    } else {
        consecutive == 1
    }
}

/// What one [`RewardRecognition::poll`] reports.
#[derive(Clone, Debug, Default)]
pub struct RecognitionUpdate {
    pub recognized: Option<RecognizedRewards>,
    pub hide: bool,
    /// The screen could not be read this look, so the last published view is stale but the
    /// screen may still be up. Distinct from `hide`, which says the screen is gone.
    pub unreadable: bool,
    pub failure: Option<FailureTrace>,
}

/// A recognized card set with its one-shot initial-publication token.
#[derive(Clone, Debug)]
pub struct RecognizedRewards {
    /// The cards in screen order; each card's confidence is the score its read matched at.
    pub cards: Vec<RewardObservation>,
    pub elapsed: Duration,
    pub publication: RewardPublication,
}

/// A capture failure with its real reason and the real time the attempt took.
#[derive(Clone, Debug)]
pub struct FailureTrace {
    pub reason: String,
    pub elapsed: Duration,
}

/// A token for one appearance of an ordered set of rewards. Effects run under the session
/// lock: fetch prices before entering the guard, and only apply the result inside it.
#[derive(Clone, Debug)]
pub struct RewardPublication {
    appearance: u64,
    shared: Weak<Shared>,
}

impl RewardPublication {
    /// Publish once, while both the appearance and the evidence behind this read are current.
    pub fn publish(&self, effect: impl FnOnce()) -> bool {
        let Some(shared) = self.shared.upgrade() else {
            return false;
        };
        let mut session = lock(&shared.session);
        let revision = session.evidence.revision;
        if self.appearance != session.appearance {
            return false;
        }
        let Some(accepted) = &mut session.accepted else {
            return false;
        };
        if accepted.published || accepted.revision != revision {
            return false;
        }
        accepted.published = true;
        effect();
        true
    }

    /// Apply a delayed effect to the published appearance. Later log evidence alone does not
    /// replace the cards already on screen.
    pub fn if_current(&self, effect: impl FnOnce()) -> bool {
        let Some(shared) = self.shared.upgrade() else {
            return false;
        };
        let session = lock(&shared.session);
        if self.appearance != session.appearance
            || !session.accepted.as_ref().is_some_and(|set| set.published)
        {
            return false;
        }
        effect();
        true
    }
}

/// The deep recognition module: background reader, candidate pool, constraints and the
/// publication gate.
pub struct RewardRecognition<S, F>
where
    S: VisualRewardSource + 'static,
    F: Fn() -> S + Send + Sync + 'static,
{
    shared: Arc<Shared>,
    catalog: Option<CatalogIndex>,
    relics: Option<RelicRewardIndex>,
    rewards: Vec<RewardCatalogEntry>,
    resolved: bool,
    worker: Option<JoinHandle<()>>,
    _source: std::marker::PhantomData<fn() -> S>,
    _factory: std::marker::PhantomData<fn() -> F>,
}

impl<S, F> RewardRecognition<S, F>
where
    S: VisualRewardSource + 'static,
    F: Fn() -> S + Send + Sync + 'static,
{
    /// Create the deep recognition module.
    ///
    /// `catalog`/`relics` derive the per-squad candidate pool on each baseline; `rewards`
    /// is the reward catalog used to translate candidates into OCR-match entries and to
    /// expose the pool through [`RewardRecognition::pool_entries`]. With every name the relic
    /// tables list, it is also what a near-exact read may name a card from when the pool lacks it.
    pub fn new(
        catalog: Option<CatalogIndex>,
        relics: Option<RelicRewardIndex>,
        rewards: Vec<RewardCatalogEntry>,
        timing: RecognitionTiming,
        make_source: F,
    ) -> Self {
        let card_catalogue = card_catalogue(&rewards, relics.as_ref());
        let shared = Arc::new(Shared {
            session: Mutex::new(Session::new(card_catalogue)),
            wake: Condvar::new(),
            timing,
            make_source: Box::new(move || Box::new(make_source()) as Box<dyn VisualRewardSource>),
        });

        let worker_core = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("reward-recognition".into())
            .spawn(move || worker_loop(worker_core))
            .expect("spawning the reward recognition worker");
        Self {
            shared,
            catalog,
            relics,
            rewards,
            resolved: false,
            worker: Some(handle),
            _source: std::marker::PhantomData,
            _factory: std::marker::PhantomData,
        }
    }

    /// Update recognition context from a log event. Never performs a capture or a join.
    pub fn observe(&mut self, event: &RewardLogEvent) {
        match event {
            RewardLogEvent::BaselineRequested { relic_paths } => {
                self.set_pool(relic_paths);
            }
            RewardLogEvent::ChoicesReady {
                expected_choices,
                local_reward_path,
            } => {
                let context = ConstraintContext {
                    expected_choices: Some(*expected_choices),
                    local_reward: self.local_reward_name(local_reward_path),
                };
                self.set_constraint(Some(context));
            }
            RewardLogEvent::ResponsesComplete {
                screen_order,
                local_reward_path,
                ..
            } => {
                let context = ConstraintContext {
                    expected_choices: Some(screen_order.len()),
                    local_reward: self.local_reward_name(local_reward_path),
                };
                self.set_constraint(Some(context));
            }
            RewardLogEvent::Closed => self.close(),
            RewardLogEvent::RewardWindowOpened
            | RewardLogEvent::ResponderExpected { .. }
            | RewardLogEvent::ResponderReceived { .. } => {}
        }
    }

    fn build_pool(&self, relic_paths: &[String]) -> Arc<PoolSnapshot> {
        let candidates = match (&self.catalog, &self.relics) {
            (Some(catalog), Some(relics)) => {
                relics.candidates_for_projection_paths(relic_paths, catalog)
            }
            _ => Vec::new(),
        };
        Arc::new(PoolSnapshot {
            entries: pool_entries(&candidates, &self.rewards),
            candidates,
            relics: relic_paths.to_vec(),
            complete: !relic_paths.is_empty()
                && self.relics.as_ref().is_some_and(|relics| {
                    relics.known_projection_path_count(relic_paths) == relic_paths.len()
                }),
        })
    }

    fn set_pool(&mut self, relic_paths: &[String]) {
        let pool = self.build_pool(relic_paths);
        let mut session = lock(&self.shared.session);
        if session.evidence.pool.is_none() {
            session.evidence.epoch += 1;
        }
        session.evidence.pool = Some(pool);
        session.evidence.paused = false;
        session.revise();
        self.shared.wake.notify_one();
    }

    fn set_constraint(&mut self, context: Option<ConstraintContext>) {
        let mut session = lock(&self.shared.session);
        session.evidence.constraint = context.map(Arc::new);
        session.revise();
        self.shared.wake.notify_one();
    }

    /// The local player's reward as the item catalogue names it. EE.log logs it by its StoreItems
    /// path and the catalogue keys most items under Types, so both are looked up. The pool cannot
    /// answer this: a pool reward carries the paths of the item its name strips to, and a
    /// blueprint's name strips to its weapon or part rather than to the recipe the log names. A
    /// path the catalogue does not know, Forma's blueprint among them, leaves the read unchecked.
    fn local_reward_name(&self, local_reward_path: &Option<String>) -> Option<String> {
        let path = local_reward_path.as_deref()?;
        let catalog = self.catalog.as_ref()?;
        let types_path = path
            .strip_prefix("/Lotus/StoreItems")
            .map(|suffix| format!("/Lotus{suffix}"));
        catalog
            .resolve(path)
            .or_else(|| {
                types_path
                    .as_deref()
                    .and_then(|types| catalog.resolve(types))
            })
            .map(|metadata| metadata.name().to_owned())
    }

    /// Nonblocking close: invalidate the active epoch, pending reads, constraints and
    /// candidate context, and retire publication tokens. The worker drops its source on
    /// its own thread; `shutdown` joins it first when revocation requires it.
    pub fn close(&mut self) {
        let mut session = lock(&self.shared.session);
        session.evidence.pool = None;
        session.evidence.constraint = None;
        session.evidence.paused = false;
        session.retire();
        self.resolved = false;
        self.shared.wake.notify_one();
    }

    /// Suspend recognition while the game process is absent: retire the epoch and drop the
    /// capture source without clearing the pool, so recognition resumes when the process
    /// returns. Idempotent: repeated ticks while absent do no further work. Never waits for
    /// capture or joins.
    pub fn suspend(&mut self) {
        let mut session = lock(&self.shared.session);
        if !session.evidence.paused {
            session.evidence.paused = true;
            session.retire();
            self.resolved = false;
            self.shared.wake.notify_one();
        }
    }

    /// Resume after [`RewardRecognition::suspend`]: the process is present again, so the worker
    /// may capture against the preserved pool. No-op unless suspended. Never blocks.
    pub fn resume(&mut self) {
        let mut session = lock(&self.shared.session);
        if session.evidence.paused {
            session.evidence.paused = false;
            session.revise();
            self.shared.wake.notify_one();
        }
    }

    /// Signal the worker to exit and join it. Terminal: the worker thread ends here.
    /// Normal screen/mission turnover uses `close`, which retires the epoch but keeps the
    /// worker alive for the next baseline.
    pub fn shutdown(&mut self) {
        if let Some(handle) = self.worker.take() {
            let mut session = lock(&self.shared.session);
            session.stopped = true;
            session.retire();
            self.resolved = false;
            self.shared.wake.notify_one();
            drop(session);
            let _ = handle.join();
        }
    }

    /// Drain the last close boundary before any read that recovered after it.
    pub fn poll(&mut self) -> RecognitionUpdate {
        let mut session = lock(&self.shared.session);
        if std::mem::take(&mut session.pending.hide) {
            return RecognitionUpdate {
                hide: true,
                unreadable: true,
                ..Default::default()
            };
        }
        let update = std::mem::take(&mut session.pending);
        self.resolved |= update.recognized.is_some();
        update
    }

    /// The currently active candidate needles (for gated memory diagnostics).
    pub fn candidates(&self) -> Vec<RewardNeedle> {
        lock(&self.shared.session)
            .evidence
            .pool
            .as_ref()
            .map(|pool| pool.candidates.clone())
            .unwrap_or_default()
    }

    /// The reward-catalog entries the current pool resolves to (for price warming).
    pub fn pool_entries(&self) -> Vec<RewardCatalogEntry> {
        lock(&self.shared.session)
            .evidence
            .pool
            .as_ref()
            .map(|pool| pool.entries.clone())
            .unwrap_or_default()
    }

    /// The full reward catalog this module was constructed with.
    pub fn rewards(&self) -> &[RewardCatalogEntry] {
        &self.rewards
    }

    /// Whether the relic table in use knows this projection path.
    ///
    /// The table is replaced when a newer one is fetched, so this answers for the table in
    /// hand rather than for the one the session started with.
    pub fn knows_relic(&self, projection_path: &str) -> bool {
        self.relics
            .as_ref()
            .is_some_and(|index| index.knows_projection_path(projection_path))
    }

    /// Adopt a refreshed table for the latest squad, without opening or resuming recognition.
    pub fn replace_relic_table(&mut self, relics: RelicRewardIndex) {
        let catalogue = card_catalogue(&self.rewards, Some(&relics)).into();
        self.relics = Some(relics);
        let previous = lock(&self.shared.session).evidence.pool.clone();
        let pool = previous.map(|pool| self.build_pool(&pool.relics));
        let mut session = lock(&self.shared.session);
        session.evidence.catalogue = catalogue;
        session.evidence.pool = pool;
        session.revise();
        self.shared.wake.notify_one();
    }

    /// Whether this epoch has delivered a recognition, even if its screen has since gone.
    pub fn resolved(&self) -> bool {
        self.resolved
    }
}

impl<S, F> Drop for RewardRecognition<S, F>
where
    S: VisualRewardSource + 'static,
    F: Fn() -> S + Send + Sync + 'static,
{
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn lock<T>(guard: &Mutex<T>) -> MutexGuard<'_, T> {
    guard.lock().unwrap()
}

struct Shared {
    session: Mutex<Session>,
    wake: Condvar,
    timing: RecognitionTiming,
    make_source: Box<dyn Fn() -> Box<dyn VisualRewardSource> + Send + Sync>,
}

struct Session {
    evidence: Evidence,
    stopped: bool,
    accepted: Option<AcceptedSet>,
    appearance: u64,
    pending: RecognitionUpdate,
}

#[derive(Clone, Default)]
struct Evidence {
    epoch: u64,
    revision: u64,
    paused: bool,
    pool: Option<Arc<PoolSnapshot>>,
    catalogue: Arc<[RewardCatalogEntry]>,
    constraint: Option<Arc<ConstraintContext>>,
}

struct PoolSnapshot {
    relics: Vec<String>,
    candidates: Vec<RewardNeedle>,
    entries: Vec<RewardCatalogEntry>,
    complete: bool,
}
#[derive(Clone, Debug)]
struct ConstraintContext {
    /// The number of cards EE.log expects on screen, once it has said so.
    expected_choices: Option<usize>,
    /// The local player's reward as the item catalogue names it, once EE.log stated it.
    local_reward: Option<String>,
}

struct AcceptedSet {
    names: Vec<String>,
    revision: u64,
    published: bool,
}

impl Session {
    fn new(catalogue: Vec<RewardCatalogEntry>) -> Self {
        Self {
            evidence: Evidence {
                catalogue: catalogue.into(),
                ..Default::default()
            },
            stopped: false,
            accepted: None,
            appearance: 0,
            pending: RecognitionUpdate::default(),
        }
    }

    fn revise(&mut self) {
        self.evidence.revision += 1;
        self.pending.recognized = None;
        self.pending.failure = None;
    }

    fn retire(&mut self) {
        self.evidence.epoch += 1;
        self.revise();
        self.accepted = None;
        self.pending.hide = false;
    }

    fn gone(&mut self) {
        self.accepted = None;
        self.pending = RecognitionUpdate {
            hide: true,
            ..Default::default()
        };
    }

    fn fail(&mut self, reason: &str, elapsed: Duration) {
        self.pending.failure = Some(FailureTrace {
            reason: reason.into(),
            elapsed,
        });
    }

    fn accept(&mut self, read: Vec<(String, f32)>, elapsed: Duration, shared: &Arc<Shared>) {
        self.pending.failure = None;
        if self.accepted.as_ref().is_some_and(|set| {
            (set.published || set.revision == self.evidence.revision)
                && set.names.iter().eq(read.iter().map(|(name, _)| name))
        }) {
            return;
        }
        self.appearance += 1;
        self.accepted = Some(AcceptedSet {
            names: read.iter().map(|(name, _)| name.clone()).collect(),
            revision: self.evidence.revision,
            published: false,
        });
        self.pending.recognized = Some(RecognizedRewards {
            cards: read
                .into_iter()
                .map(|(name, confidence)| RewardObservation { name, confidence })
                .collect(),
            elapsed,
            publication: RewardPublication {
                appearance: self.appearance,
                shared: Arc::downgrade(shared),
            },
        });
    }
}

/// The narrow relic pool as catalog entries, so a fuzzy read can only name a reward this
/// squad's relics can produce. Duplicate choices (two relics with the same reward) appear
/// once.
fn pool_entries(
    candidates: &[RewardNeedle],
    rewards: &[RewardCatalogEntry],
) -> Vec<RewardCatalogEntry> {
    let mut entries = Vec::with_capacity(candidates.len());
    for needle in candidates {
        let name = needle.choice_name();
        if entries
            .iter()
            .any(|entry: &RewardCatalogEntry| entry.name == name)
        {
            continue;
        }
        let ducats = rewards
            .iter()
            .find(|entry| warframe_acquisition::reward_name_matches(&entry.name, name))
            .map_or(0, |entry| entry.ducats);
        entries.push(RewardCatalogEntry {
            name: name.to_owned(),
            ducats,
        });
    }
    entries
}

/// What a near-exact read may name outside the squad's pool: every Prime part the item catalogue
/// knows, and every reward the relic tables list. Forma is not a Prime part, so only the relic
/// tables spell it the way a card does.
fn card_catalogue(
    rewards: &[RewardCatalogEntry],
    relics: Option<&RelicRewardIndex>,
) -> Vec<RewardCatalogEntry> {
    let mut seen = BTreeSet::new();
    let mut catalogue = Vec::with_capacity(rewards.len());
    for entry in rewards {
        if seen.insert(entry.name.as_str()) {
            catalogue.push(entry.clone());
        }
    }
    for name in relics.into_iter().flat_map(RelicRewardIndex::reward_names) {
        if seen.insert(name) {
            let ducats = rewards
                .iter()
                .find(|entry| warframe_acquisition::reward_name_matches(&entry.name, name))
                .map_or(0, |entry| entry.ducats);
            catalogue.push(RewardCatalogEntry {
                name: name.to_owned(),
                ducats,
            });
        }
    }
    catalogue
}

/// Whether a card is the reward EE.log logged. The log's reward takes the catalogue's spelling and
/// a card the relic table's, which can add a count or a trailing "Blueprint": the card "1200X
/// Kuva" is the logged "Kuva".
fn names_logged_reward(card: &str, logged: &str) -> bool {
    warframe_acquisition::reward_name_matches(logged, card)
        || warframe_acquisition::reward_name_matches(card, logged)
}

fn worker_loop(shared: Arc<Shared>) {
    let mut source = None;
    let mut last_epoch = None;
    let mut last_revision = 0;
    let mut session_deadline = Instant::now();
    let mut fast_deadline = None;
    let mut found = false;
    let mut missed = 0;
    let mut last_failure = None;
    let mut warn_reason = None;
    let mut warn_streak = 0_u32;

    loop {
        let evidence = {
            let session = lock(&shared.session);
            if session.stopped {
                break;
            }
            session.evidence.clone()
        };
        let Some(pool) = evidence.pool.as_ref().filter(|_| !evidence.paused) else {
            source = None;
            last_epoch = None;
            wait_for_change(&shared, evidence.revision, None);
            continue;
        };
        let now = Instant::now();
        if last_epoch != Some(evidence.epoch) {
            last_epoch = Some(evidence.epoch);
            source = None;
            found = false;
            missed = 0;
            warn_reason = None;
            warn_streak = 0;
            session_deadline = now + shared.timing.lifetime;
        }
        if last_revision != evidence.revision {
            last_revision = evidence.revision;
            fast_deadline = Some(now + shared.timing.retry_deadline);
            last_failure = None;
        }
        if now >= session_deadline {
            source = None;
            wait_for_change(&shared, evidence.revision, None);
            continue;
        }
        // A listed relic with no rewards can use the catalogue; an unknown relic cannot.
        if !pool.complete || (pool.entries.is_empty() && evidence.catalogue.is_empty()) {
            wait_for_change(&shared, evidence.revision, Some(session_deadline - now));
            continue;
        }

        let in_fast = fast_deadline.is_some_and(|deadline| now < deadline);
        if !in_fast
            && fast_deadline.take().is_some()
            && !found
            && let Some((reason, elapsed)) = last_failure
        {
            let mut session = lock(&shared.session);
            if session.evidence.revision != evidence.revision {
                continue;
            }
            session.fail(reason, elapsed);
        }
        let creating_source = source.is_none();
        let source_ref = source.get_or_insert_with(|| (shared.make_source)());
        // Initialization can outlast close or a squad change. Don't start a capture for it.
        if creating_source && lock(&shared.session).evidence.revision != evidence.revision {
            continue;
        }
        let started = Instant::now();
        let outcome = source_ref.choices(CardCandidates {
            pool: &pool.entries,
            catalog: &evidence.catalogue,
        });
        let elapsed = started.elapsed();
        let mut session = lock(&shared.session);
        if session.evidence.revision != evidence.revision || session.stopped {
            continue;
        }

        let constraint = evidence.constraint.as_deref();
        let failure = match outcome {
            Err(reason) => Some((reason, true)),
            Ok(read) if read.len() < 2 => Some(("a reward card read as blank", true)),
            Ok(read) => {
                let local = constraint.and_then(|c| c.local_reward.as_deref());
                let expected = constraint.and_then(|c| c.expected_choices);
                if local.is_some_and(|local| {
                    !read
                        .iter()
                        .any(|(name, _)| names_logged_reward(name, local))
                }) {
                    Some(("the reward screen did not show the logged reward", false))
                } else if expected.is_some_and(|n| read.len() != n) {
                    Some((
                        "the reward screen showed a different number of cards",
                        false,
                    ))
                } else {
                    if !found && log::log_enabled!(log::Level::Info) {
                        let relics = pool
                            .relics
                            .iter()
                            .map(|path| path.rsplit('/').next().unwrap_or(path))
                            .collect::<Vec<_>>();
                        let scored = read
                            .iter()
                            .map(|(name, score)| format!("{name:?} {score:.2}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        log::info!(
                            "reward: published cards=[{scored}] pool={} relics={relics:?}",
                            pool.entries.len()
                        );
                    }
                    session.accept(read, elapsed, &shared);
                    found = true;
                    missed = 0;
                    fast_deadline = None;
                    warn_reason = None;
                    warn_streak = 0;
                    None
                }
            }
        };
        let mut gone = false;
        if let Some((reason, unreadable)) = failure {
            last_failure = Some((reason, elapsed));
            if !in_fast {
                session.fail(reason, elapsed);
                warn_streak = if warn_reason == Some(reason) {
                    warn_streak.saturating_add(1)
                } else {
                    1
                };
                warn_reason = Some(reason);
                if poll_failure_is_worth_warning(reason, warn_streak) {
                    log::warn!("[DEBUG-recognition] read failed: {reason}");
                } else {
                    log::debug!("[DEBUG-recognition] read failed: {reason} (x{warn_streak})");
                }
            }
            if !unreadable {
                missed = 0;
            } else if found {
                missed += 1;
                if missed == 2 {
                    log::debug!("[DEBUG-recognition] reward screen gone");
                    session.gone();
                    gone = true;
                    found = false;
                    missed = 0;
                    warn_reason = None;
                    warn_streak = 0;
                }
            }
        }
        drop(session);
        if gone {
            source = None;
        }
        let interval = if found {
            shared.timing.watch_interval
        } else if in_fast {
            shared.timing.retry_interval
        } else {
            shared.timing.interval
        };
        wait_for_change(&shared, evidence.revision, Some(interval));
    }
}

fn wait_for_change(shared: &Shared, revision: u64, duration: Option<Duration>) {
    let session = lock(&shared.session);
    let unchanged = |s: &mut Session| !s.stopped && s.evidence.revision == revision;
    if let Some(timeout) = duration {
        drop(
            shared
                .wake
                .wait_timeout_while(session, timeout, unchanged)
                .unwrap(),
        );
    } else {
        drop(shared.wake.wait_while(session, unchanged).unwrap());
    }
}

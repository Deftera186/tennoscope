//! The recognition worker owns its capture adapter. Scripted reads exercise its public session
//! and publication contracts without capturing a game window.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use app_lib::reward_recognition::{RecognitionTiming, RecognizedRewards, RewardRecognition};
use app_lib::{
    CardCandidates, RewardLogEvent, RewardObservation, VisualRewardSource, best_card_match,
};
use warframe_acquisition::{CatalogIndex, RelicRewardIndex, RewardCatalogEntry};

// ---------------------------------------------------------------------------
// Fixtures: real WFCD catalog + relic-index JSON, so candidate provenance,
// pool sizing and StoreItems-vs-Types path matching come from the real codecs.
// ---------------------------------------------------------------------------

const CATALOG_JSON: &str = r#"[
  {"uniqueName":"/Lotus/Weapons/Tenno/Primary/PerigalePrime","name":"Perigale Prime","type":"Primary","category":"Primary","masterable":true,"components":[
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/PerigalePrimeBlueprint","name":"Blueprint","tradable":true,"ducats":45,"primeSellingPrice":45},
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/PerigalePrimeBarrelComponent","name":"Barrel","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"PerigalePrimeBarrel.png"},
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/PerigalePrimeReceiverComponent","name":"Receiver","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"PerigalePrimeReceiver.png"},
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/PerigalePrimeStockComponent","name":"Stock","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"PerigalePrimeStock.png"}
  ]},
  {"uniqueName":"/Lotus/Weapons/Tenno/Primary/BurstonPrime","name":"Burston Prime","type":"Primary","category":"Primary","masterable":true,"components":[
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/BurstonPrimeBarrelComponent","name":"Barrel","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"BurstonPrimeBarrel.png"},
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/BurstonPrimeReceiverComponent","name":"Receiver","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"BurstonPrimeReceiver.png"},
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/BurstonPrimeStockComponent","name":"Stock","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"BurstonPrimeStock.png"}
  ]},
  {"uniqueName":"/Lotus/Weapons/Tenno/Primary/VastoPrime","name":"Vasto Prime","type":"Primary","category":"Primary","masterable":true,"components":[
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/VastoPrimeBarrelComponent","name":"Barrel","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"VastoPrimeBarrel.png"},
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/VastoPrimeReceiverComponent","name":"Receiver","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"VastoPrimeReceiver.png"},
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/VastoPrimeStockComponent","name":"Stock","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"VastoPrimeStock.png"}
  ]},
  {"uniqueName":"/Lotus/Powersuits/BrokenFrame/XakuPrime","name":"Xaku Prime","type":"Warframe","category":"Warframes","masterable":true,"components":[
    {"uniqueName":"/Lotus/Types/Recipes/Warframes/XakuPrimeHelmetComponent","name":"Neuroptics","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"XakuPrimeHelmet.png"}
  ]},
  {"uniqueName":"/Lotus/Weapons/Tenno/Primary/CitrinePrime","name":"Citrine Prime","type":"Primary","category":"Primary","masterable":true,"components":[
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/CitrinePrimeBlueprint","name":"Blueprint","tradable":true,"ducats":45,"primeSellingPrice":45},
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/CitrinePrimeChassisComponent","name":"Chassis","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"CitrinePrimeChassis.png"}
  ]},
  {"uniqueName":"/Lotus/Weapons/Tenno/Primary/CorufellPrime","name":"Corufell Prime","type":"Primary","category":"Primary","masterable":true,"components":[
    {"uniqueName":"/Lotus/Types/Recipes/Weapons/CorufellPrimeReceiverComponent","name":"Receiver","tradable":true,"ducats":15,"primeSellingPrice":15,"imageName":"CorufellPrimeReceiver.png"}
  ]},
  {"uniqueName":"/Lotus/Types/Items/MiscItems/Kuva","name":"Kuva","type":"Resource","category":"Resources"}
]"#;

const RELICS_JSON: &str = r#"[
  {"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionEarlyBronze","name":"Lith E1 Intact","rewards":[
    {"item":{"name":"Perigale Prime Receiver"}},
    {"item":{"name":"Vasto Prime Stock"}}
  ]},
  {"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionGrownBronze","name":"Lith G1 Intact","rewards":[
    {"item":{"name":"Burston Prime Receiver"}},
    {"item":{"name":"Forma Blueprint"}}
  ]},
  {"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionLaterBronze","name":"Lith L1 Intact","rewards":[
    {"item":{"name":"Burston Prime Receiver"}},
    {"item":{"name":"Xaku Prime Neuroptics Blueprint"}}
  ]},
  {"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionBlueprintBronze","name":"Lith B1 Intact","rewards":[
    {"item":{"name":"Perigale Prime Blueprint"}},
    {"item":{"name":"Vasto Prime Stock"}}
  ]},
  {"uniqueName":"/Lotus/Types/Game/Projections/T5VoidProjectionKuvaBronze","name":"Requiem I Intact","rewards":[
    {"item":{"name":"1200X Kuva"}},
    {"item":{"name":"Vasto Prime Stock"}}
  ]},
  {"uniqueName":"/Lotus/Types/Game/Projections/T2VoidProjectionProteaIvaraVaultAPlatinum","name":"Meso I3 Radiant","rewards":[]}
]"#;

const EARLY_RELIC: &str = "/Lotus/Types/Game/Projections/T1VoidProjectionEarlyBronze";
const GROWN_RELIC: &str = "/Lotus/Types/Game/Projections/T1VoidProjectionGrownBronze";
const LATER_RELIC: &str = "/Lotus/Types/Game/Projections/T1VoidProjectionLaterBronze";
const BLUEPRINT_RELIC: &str = "/Lotus/Types/Game/Projections/T1VoidProjectionBlueprintBronze";
const REQUIEM_RELIC: &str = "/Lotus/Types/Game/Projections/T5VoidProjectionKuvaBronze";
/// A live Prime Resurgence relic that WFCD lists with an empty rewards array.
const REWARDLESS_RELIC: &str =
    "/Lotus/Types/Game/Projections/T2VoidProjectionProteaIvaraVaultAPlatinum";

fn catalog() -> CatalogIndex {
    CatalogIndex::from_wfcd_json(CATALOG_JSON.as_bytes()).expect("catalog fixture parses")
}

fn relics() -> RelicRewardIndex {
    RelicRewardIndex::from_wfcd_json(RELICS_JSON.as_bytes()).expect("relic fixture parses")
}

/// A newer relic table, the kind a fetch during a session brings: it knows the relics the
/// table in hand has never heard of.
fn relics_with_citrine() -> RelicRewardIndex {
    RelicRewardIndex::from_wfcd_json(
        br#"[
  {"uniqueName":"/Lotus/Types/Game/Projections/T4VoidProjectionStyanaxPrimeA21","name":"Styanax Prime A21","rewards":[
    {"item":{"name":"Citrine Prime Chassis Blueprint"}},
    {"item":{"name":"Corufell Prime Receiver"}}
  ]}
]"#,
    )
    .expect("the newer relic fixture parses")
}

fn rewards() -> Vec<RewardCatalogEntry> {
    catalog().reward_entries()
}

/// Fast everywhere, so a test measures behaviour rather than wall-clock.
fn timing() -> RecognitionTiming {
    RecognitionTiming {
        interval: Duration::from_millis(25),
        watch_interval: Duration::from_millis(25),
        lifetime: Duration::from_secs(5),
        retry_interval: Duration::from_millis(20),
        retry_deadline: Duration::from_millis(40),
    }
}

fn names(entries: &[RewardCatalogEntry]) -> Vec<String> {
    entries.iter().map(|entry| entry.name.clone()).collect()
}

fn card_names(recognized: &RecognizedRewards) -> Vec<String> {
    recognized
        .cards
        .iter()
        .map(|card| card.name.clone())
        .collect()
}

fn entry(name: &str) -> RewardCatalogEntry {
    RewardCatalogEntry {
        name: name.to_owned(),
        ducats: 15,
    }
}

fn baseline(paths: &[&str]) -> RewardLogEvent {
    RewardLogEvent::BaselineRequested {
        relic_paths: paths.iter().map(|path| (*path).to_owned()).collect(),
    }
}

fn choices_ready(expected: usize, local: Option<&str>) -> RewardLogEvent {
    RewardLogEvent::ChoicesReady {
        expected_choices: expected,
        local_reward_path: local.map(str::to_owned),
    }
}

// ---------------------------------------------------------------------------
// Scripted capture adapter. The worker makes one instance per open epoch; the
// test thread sees each capture start, gates its release, and is told when the
// instance is dropped -- so no sleep is ever needed to catch a race.
// ---------------------------------------------------------------------------

enum Frame {
    /// Every card read exactly.
    Names(Vec<String>),
    /// Each card read at the given score.
    Cards(Vec<(String, f32)>),
    Blank,
    /// Signal start, then wait on the gate before returning `frame`.
    Gated(Box<Frame>),
}

struct Coordination {
    script: Mutex<Vec<Frame>>,
    capture_started: Mutex<mpsc::Sender<()>>,
    /// Gates consumed in order: each gated frame blocks on the next receiver
    /// the test stacked, so a script can hold the worker mid-flight more than
    /// once.
    gate_stack: Mutex<Vec<mpsc::Receiver<()>>>,
    dropped: Mutex<mpsc::Sender<usize>>,
    captures: AtomicUsize,
    made: AtomicUsize,
}

struct ScriptedSource {
    coordination: Arc<Coordination>,
    drop_signal: Option<mpsc::Sender<usize>>,
}

impl ScriptedSource {
    /// Pop the next scripted frame; a leftover `Names`/`Cards`/`Blank` frame repeats so
    /// a screen reads the same cards until the script moves on. Gated frames
    /// are one-shot: the gate is what paces them.
    fn next_frame(&self) -> Option<Frame> {
        let mut script = self.coordination.script.lock().expect("script lock");
        if script.is_empty() {
            return None;
        }
        if script.len() == 1 && !matches!(script[0], Frame::Gated(_)) {
            match &script[0] {
                Frame::Names(names) => {
                    let names = names.clone();
                    drop(script);
                    return Some(Frame::Names(names));
                }
                Frame::Cards(cards) => {
                    let cards = cards.clone();
                    drop(script);
                    return Some(Frame::Cards(cards));
                }
                Frame::Blank => {
                    drop(script);
                    return Some(Frame::Blank);
                }
                Frame::Gated(_) => unreachable!(),
            }
        }
        Some(script.remove(0))
    }
}

impl VisualRewardSource for ScriptedSource {
    fn choices(
        &mut self,
        candidates: CardCandidates<'_>,
    ) -> Result<Vec<(String, f32)>, &'static str> {
        self.coordination.captures.fetch_add(1, Ordering::AcqRel);
        // The test thread reads `captures` and gates; the signal is a hint it
        // may have already left during teardown, so a missing listener is fine.
        let _ = self
            .coordination
            .capture_started
            .lock()
            .expect("capture signal lock")
            .send(());
        // What the screen reader answers when it is handed nothing to match against.
        if candidates.pool.is_empty() && candidates.catalog.is_empty() {
            return Err("no reward candidates");
        }
        match self.next_frame() {
            Some(Frame::Gated(frame)) => {
                let gate = self
                    .coordination
                    .gate_stack
                    .lock()
                    .expect("gate lock")
                    .drain(..1)
                    .next()
                    .expect("a gated frame requires a gate");
                gate.recv_timeout(Duration::from_secs(5))
                    .expect("gated capture was not released");
                self.frame_result(*frame)
            }
            Some(frame) => self.frame_result(frame),
            None => Err("a reward card read as blank"),
        }
    }
}

impl ScriptedSource {
    fn frame_result(&mut self, frame: Frame) -> Result<Vec<(String, f32)>, &'static str> {
        match frame {
            Frame::Names(names) => Ok(names.into_iter().map(|name| (name, 1.0)).collect()),
            Frame::Cards(cards) => Ok(cards),
            Frame::Blank => Err("a reward card read as blank"),
            Frame::Gated(_) => unreachable!("Gated frames are unwrapped before frame_result"),
        }
    }
}

impl Drop for ScriptedSource {
    fn drop(&mut self) {
        let _ = self
            .drop_signal
            .take()
            .and_then(|signal| signal.send(1).ok());
    }
}

/// Auto-releases a worker capture whose gate is held, so an assertion failure
/// in the test body cannot leave the worker blocked at Drop.
struct GateGuard(Option<mpsc::Sender<()>>);

impl GateGuard {
    fn release(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

impl Drop for GateGuard {
    fn drop(&mut self) {
        self.release();
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn coordination(script: Vec<Frame>) -> Arc<Coordination> {
    let (capture_started_tx, _) = mpsc::channel();
    Arc::new(Coordination {
        script: Mutex::new(script),
        capture_started: Mutex::new(capture_started_tx),
        gate_stack: Mutex::new(Vec::new()),
        dropped: Mutex::new(mpsc::channel().0),
        captures: AtomicUsize::new(0),
        made: AtomicUsize::new(0),
    })
}

impl Coordination {
    /// Stack a receiver the next gated frame will block on. Returns the sender
    /// half so a test can build a `GateGuard` from it; the worker's `recv`
    /// unblocks when the guard is released (or dropped during a panic).
    fn stack_gate(&self) -> mpsc::Sender<()> {
        let (gate_tx, gate_rx) = mpsc::channel();
        self.gate_stack.lock().expect("gate lock").push(gate_rx);
        gate_tx
    }
}

fn recognition(
    coordination: &Arc<Coordination>,
) -> RewardRecognition<ScriptedSource, impl Fn() -> ScriptedSource + Send + Sync + 'static> {
    recognition_with_table(coordination, Some(relics()))
}

/// A reader with the given relic table, so a test can start with no table at all.
fn recognition_with_table(
    coordination: &Arc<Coordination>,
    relics: Option<RelicRewardIndex>,
) -> RewardRecognition<ScriptedSource, impl Fn() -> ScriptedSource + Send + Sync + 'static> {
    let coordination_for_factory = Arc::clone(coordination);
    RewardRecognition::new(Some(catalog()), relics, rewards(), timing(), move || {
        coordination_for_factory.made.fetch_add(1, Ordering::AcqRel);
        ScriptedSource {
            coordination: Arc::clone(&coordination_for_factory),
            drop_signal: Some(
                coordination_for_factory
                    .dropped
                    .lock()
                    .expect("drop lock")
                    .clone(),
            ),
        }
    })
}

fn wait_for_capture(coordination: &Coordination, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while coordination.captures.load(Ordering::Acquire) < expected {
        if Instant::now() >= deadline {
            panic!("capture #{} never started", expected);
        }
        std::thread::yield_now();
    }
}

fn gated_frames(frames: Vec<Frame>) -> (Arc<Coordination>, Vec<GateGuard>) {
    let count = frames.len() + 1;
    let coordination = coordination(
        frames
            .into_iter()
            .chain([Frame::Blank])
            .map(|frame| Frame::Gated(Box::new(frame)))
            .collect(),
    );
    let gates = (0..count)
        .map(|_| GateGuard(Some(coordination.stack_gate())))
        .collect();
    (coordination, gates)
}

/// Once the next capture starts, the previous frame has reached the recognition mailbox.
fn finish_frame(coordination: &Coordination, gates: &mut [GateGuard], frame: usize) {
    gates[frame - 1].release();
    wait_for_capture(coordination, frame + 1);
}

/// Poll until the next recognized set or five seconds of deadlock protection.
fn drain_recognized<S: VisualRewardSource + 'static>(
    recognition: &mut RewardRecognition<S, impl Fn() -> S + Send + Sync + 'static>,
) -> RecognizedRewards {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let update = recognition.poll();
        if let Some(recognized) = update.recognized {
            return recognized;
        }
        if Instant::now() >= deadline {
            panic!("no recognized reward set");
        }
        std::thread::yield_now();
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// The whole point of the reader: a 2, 3 or 4 card read publishes with no
/// log-triggered constraints yet known, and the elapsed time is real capture
/// time rather than a fabricated zero.
#[test]
fn a_read_of_two_three_or_four_cards_publishes_without_log_constraints() {
    for (frame, expected) in [
        (
            Frame::Names(names(&[
                entry("Perigale Prime Receiver"),
                entry("Vasto Prime Stock"),
            ])),
            names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]),
        ),
        (
            Frame::Names(names(&[
                entry("Perigale Prime Receiver"),
                entry("Vasto Prime Stock"),
                entry("Burston Prime Receiver"),
            ])),
            names(&[
                entry("Perigale Prime Receiver"),
                entry("Vasto Prime Stock"),
                entry("Burston Prime Receiver"),
            ]),
        ),
        (
            Frame::Names(names(&[
                entry("Perigale Prime Receiver"),
                entry("Vasto Prime Stock"),
                entry("Burston Prime Receiver"),
                entry("Forma Blueprint"),
            ])),
            names(&[
                entry("Perigale Prime Receiver"),
                entry("Vasto Prime Stock"),
                entry("Burston Prime Receiver"),
                entry("Forma Blueprint"),
            ]),
        ),
    ] {
        let coordination = coordination(vec![frame]);
        let mut recognition = recognition(&coordination);
        recognition.observe(&baseline(&[EARLY_RELIC]));
        let update = drain_recognized(&mut recognition);
        assert_eq!(card_names(&update), expected);
        assert!(
            update.elapsed < Duration::from_secs(2),
            "elapsed must be the real capture time, not fabricated"
        );
        recognition.shutdown();
    }
}

/// The log announces the rewards before Warframe paints the cards, so the first capture reads
/// an empty screen. Retry until the cards exist rather than giving up on the first blank read.
#[test]
fn a_blank_first_read_retries_until_the_cards_are_painted() {
    let coordination = coordination(vec![
        Frame::Blank,
        Frame::Names(names(&[
            entry("Perigale Prime Receiver"),
            entry("Vasto Prime Stock"),
        ])),
    ]);
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    let update = drain_recognized(&mut recognition);
    assert_eq!(
        card_names(&update),
        names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]),
        "a later attempt must see the painted cards"
    );
    recognition.shutdown();
}

/// Arming twice with the same relics must not start a second reader: squad
/// relics are logged once per member, so the same baseline can fire several
/// times within milliseconds.
#[test]
fn duplicate_baselines_reuse_the_single_capture_source() {
    let coordination = coordination(vec![
        Frame::Gated(Box::new(Frame::Names(names(&[
            entry("Perigale Prime Receiver"),
            entry("Vasto Prime Stock"),
        ])))),
        Frame::Names(names(&[
            entry("Perigale Prime Receiver"),
            entry("Vasto Prime Stock"),
        ])),
    ]);
    let mut guard = GateGuard(Some(coordination.stack_gate()));

    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    wait_for_capture(&coordination, 1);
    // A second `BaselineRequested` with the same relics arrives mid-capture.
    recognition.observe(&baseline(&[EARLY_RELIC]));
    guard.release();
    // The single source finishes its read; shutdown joins it.
    recognition.shutdown();
    assert_eq!(
        coordination.made.load(Ordering::Acquire),
        1,
        "duplicate baselines must not create a second capture source"
    );
}

/// A squad whose relics are all absent from the relic table (a table older than
/// the relics: 2026-07-28 against Citrine/Corufell/Steflos Prime) derives an
/// empty pool. An empty pool is not enough on its own to stop the reader: the
/// reward catalogue behind the pool can name a card, and that is legitimate
/// when the table knows the relic and simply lists no rewards for it. It is not
/// legitimate when the table has never heard of the relic, because then the
/// catalogue is naming from the whole of Warframe with nothing to constrain it.
///
/// The two cases look identical to the reader today, which is why a stale table
/// turns into a read against the whole reward catalogue instead of the squad's
/// own six.
#[test]
fn a_relic_the_table_does_not_know_leaves_an_empty_pool_that_must_not_capture() {
    let coordination = coordination(vec![Frame::Names(names(&[
        entry("Citrine Prime Chassis Blueprint"),
        entry("Corufell Prime Receiver"),
    ]))]);
    let mut recognition = recognition(&coordination);
    // Two relics the 2026-07-28 table has never heard of.
    recognition.observe(&baseline(&[
        "/Lotus/Types/Game/Projections/T4VoidProjectionStyanaxPrimeA21",
        "/Lotus/Types/Game/Projections/T4VoidProjectionStyanaxPrimeA22",
    ]));
    // Give the worker several cadence intervals: the assertion is that it never
    // captures, so one interval proves nothing.
    std::thread::sleep(Duration::from_millis(120));
    let _ = recognition.poll();
    assert_eq!(
        recognition.candidates().len(),
        0,
        "two relics the table does not know must leave no candidates: the stale table resolved \
         nothing for them, and that absence is the defect being pinned"
    );
    assert!(
        recognition.pool_entries().is_empty(),
        "a pool with no candidates must hold no reward entries, so no card can be named"
    );
    assert_eq!(
        coordination.captures.load(Ordering::Acquire),
        0,
        "a relic the table has never heard of leaves nothing to constrain a card, so the reader \
         must not capture against the whole catalogue"
    );
    recognition.shutdown();
}

#[test]
fn a_partial_squad_cannot_capture_until_all_named_relics_are_known() {
    let cards = names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]);
    let coordination = coordination(vec![Frame::Names(cards.clone())]);
    let (tx, rx) = mpsc::channel();
    *coordination.capture_started.lock().unwrap() = tx;
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC, "/UnknownProjection"]));
    assert!(!recognition.pool_entries().is_empty());
    assert_eq!(
        rx.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );

    recognition.observe(&baseline(&[EARLY_RELIC, REWARDLESS_RELIC]));
    assert_eq!(card_names(&drain_recognized(&mut recognition)), cards);
}

/// A baseline that names no relics leaves nothing to match against, so
/// nothing captures; the later baseline that names one starts the reader.
#[test]
fn a_baseline_naming_no_relics_does_not_capture_until_one_does() {
    let coordination = coordination(vec![Frame::Names(names(&[
        entry("Perigale Prime Receiver"),
        entry("Vasto Prime Stock"),
    ]))]);
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[]));
    assert!(
        coordination.captures.load(Ordering::Acquire) == 0,
        "a baseline naming no relics must not capture"
    );
    std::thread::sleep(Duration::from_millis(80)); // several cadence intervals
    assert!(
        coordination.captures.load(Ordering::Acquire) == 0,
        "a baseline naming no relics must not capture across cadence intervals"
    );
    assert!(
        recognition.candidates().is_empty(),
        "no relics in the baseline resolves to no candidates"
    );

    recognition.observe(&baseline(&[EARLY_RELIC]));
    let update = drain_recognized(&mut recognition);
    assert_eq!(
        card_names(&update),
        names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")])
    );
    recognition.shutdown();
}

/// A reader with no relic table at all has nothing to constrain a read. The
/// catalogue behind the pool would name any reward in the game, so the reader
/// must wait for a table instead of capturing.
#[test]
fn a_reader_with_no_relic_table_never_captures() {
    let coordination = coordination(vec![Frame::Names(names(&[
        entry("Perigale Prime Receiver"),
        entry("Vasto Prime Stock"),
    ]))]);
    let mut recognition = recognition_with_table(&coordination, None);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    std::thread::sleep(Duration::from_millis(120)); // several capture intervals
    assert_eq!(
        coordination.captures.load(Ordering::Acquire),
        0,
        "with no table the catalogue is unconstrained, so no read is proof of anything"
    );
    recognition.shutdown();
}

/// WFCD lists some live relics with no rewards at all, so a squad that opened
/// only those has an empty pool while its cards are on screen. The reward
/// catalogue can still name a near-exact read, so the reader must capture
/// rather than wait for a pool that never fills.
#[test]
fn a_baseline_whose_relics_have_no_known_rewards_still_publishes_a_read() {
    let coordination = coordination(vec![Frame::Names(names(&[
        entry("Perigale Prime Receiver"),
        entry("Vasto Prime Stock"),
    ]))]);
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[REWARDLESS_RELIC]));
    assert!(
        recognition.pool_entries().is_empty(),
        "the relic's rewards are unknown, so the pool stays empty"
    );
    let update = drain_recognized(&mut recognition);
    assert_eq!(
        card_names(&update),
        names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")])
    );
    recognition.shutdown();
}

/// Matches each scripted card text the way the screen reader does, against whatever the worker
/// hands it, so a test sees what those candidates can name.
struct MatchingSource {
    texts: &'static [&'static str],
}

impl VisualRewardSource for MatchingSource {
    fn choices(
        &mut self,
        candidates: CardCandidates<'_>,
    ) -> Result<Vec<(String, f32)>, &'static str> {
        self.texts
            .iter()
            .map(|text| best_card_match(text, candidates).ok_or("no match"))
            .collect()
    }
}

/// Forma, the commonest card a relic drops, is not a Prime part, so the item catalogue does not
/// list it. A squad whose relics all lack known rewards has no pool either, and only the relic
/// tables, which spell every card a relic can drop, let the reader name its Forma card.
#[test]
fn a_forma_card_is_named_when_no_relic_of_the_squad_resolved() {
    assert!(
        !names(&rewards())
            .iter()
            .any(|name| name == "Forma Blueprint"),
        "the item catalogue must not already name the card, or this tests nothing"
    );
    let mut recognition =
        RewardRecognition::new(Some(catalog()), Some(relics()), rewards(), timing(), || {
            MatchingSource {
                texts: &["Forma Blueprint", "Perigale Prime Receiver"],
            }
        });
    recognition.observe(&baseline(&[REWARDLESS_RELIC]));
    let update = drain_recognized(&mut recognition);
    assert_eq!(
        card_names(&update),
        ["Forma Blueprint", "Perigale Prime Receiver"]
    );
    recognition.shutdown();
}

/// A weak read has to reach the overlay as a weak read: a card under 0.8 is
/// shown as uncertain and never crowned, which only works if the score each
/// card was read at survives to publication.
#[test]
fn a_published_read_keeps_the_score_each_card_was_read_at() {
    let coordination = coordination(vec![Frame::Cards(vec![
        ("Perigale Prime Receiver".to_owned(), 1.0),
        ("Vasto Prime Stock".to_owned(), 0.71),
    ])]);
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    let update = drain_recognized(&mut recognition);
    assert_eq!(
        update.cards,
        vec![
            RewardObservation {
                name: "Perigale Prime Receiver".to_owned(),
                confidence: 1.0,
            },
            RewardObservation {
                name: "Vasto Prime Stock".to_owned(),
                confidence: 0.71,
            },
        ]
    );
    recognition.shutdown();
}

/// The 2026-07-27 bug, ported: squad relics load one at a time, a baseline can
/// fire on the second of four, and the two later relics must still reach the
/// running reader as the pool grows.
#[test]
fn a_relic_that_loads_after_the_baseline_still_grows_the_pool() {
    let coordination = coordination(vec![Frame::Names(names(&[
        entry("Perigale Prime Receiver"),
        entry("Vasto Prime Stock"),
    ]))]);
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    let first = drain_recognized(&mut recognition);
    assert_eq!(
        card_names(&first),
        names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")])
    );

    // The third squad member's relic finishes loading after the reader is
    // already running; the pool the running reader matches against must grow.
    recognition.observe(&baseline(&[EARLY_RELIC, GROWN_RELIC]));
    let mut grown = names(&recognition.pool_entries());
    grown.sort();
    let mut expected = names(&[
        entry("Perigale Prime Receiver"),
        entry("Vasto Prime Stock"),
        entry("Burston Prime Receiver"),
        entry("Forma Blueprint"),
    ]);
    expected.sort();
    assert_eq!(
        grown, expected,
        "a relic that loads after the baseline must reach the running reader"
    );
    recognition.shutdown();
}

/// The 2026-08-20 bug, ported: a later fissure must replace the earlier one's
/// pool even when its own pool is smaller, or the closed-set match fabricates
/// confident nonsense instead of saying "not in the pool".
#[test]
fn a_later_fissure_replaces_an_earlier_larger_pool() {
    let coordination = coordination(vec![Frame::Names(names(&[
        entry("Perigale Prime Receiver"),
        entry("Vasto Prime Stock"),
    ]))]);
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    let _ = drain_recognized(&mut recognition);

    // The later fissure's single relic resolves to two names; the earlier one
    // resolved to three. The later, smaller pool must replace the larger one.
    recognition.observe(&baseline(&[LATER_RELIC]));
    assert_eq!(
        names(&recognition.pool_entries()),
        names(&[
            entry("Burston Prime Receiver"),
            entry("Xaku Prime Neuroptics Blueprint"),
        ]),
        "the earlier fissure's rewards must not survive into the later one"
    );
    recognition.shutdown();
}

/// A baseline that replaces the pool while a capture is in flight must never
/// let the stale evidence publish against the new pool: the read was taken
/// under the *old* pool, so it can only be evidence for that pool. Both pool
/// replacements and constraint changes bump the evidence revision, retiring
/// the in-flight read.
#[test]
fn a_baseline_swap_mid_capture_never_publishes_the_stale_read() {
    let coordination = coordination(vec![
        Frame::Gated(Box::new(Frame::Names(names(&[
            entry("Perigale Prime Receiver"),
            entry("Vasto Prime Stock"),
        ])))),
        // A second gate holds the worker again after the stale delivery, so the
        // test sees the wire out of the old screen before the worker can cycle.
        Frame::Gated(Box::new(Frame::Blank)),
    ]);
    let mut guard_swap = GateGuard(Some(coordination.stack_gate()));
    let mut guard_hold = GateGuard(Some(coordination.stack_gate()));

    let mut recognition = recognition(&coordination);
    // The later fissure opens while the earlier one's capture is still in flight.
    recognition.observe(&baseline(&[EARLY_RELIC]));
    wait_for_capture(&coordination, 1);
    recognition.observe(&baseline(&[LATER_RELIC]));
    guard_swap.release();
    // The worker is now wedged on the second gate: nothing else can happen
    // until released, so a stale publish can only arrive from the old screen.
    wait_for_capture(&coordination, 2);
    assert!(recognition.poll().recognized.is_none());
    guard_hold.release();
    recognition.shutdown();
}

/// A read that is missing the logged local reward, or whose card count does
/// not match, is not published -- the mismatched set must be seen rejected
/// before the valid one publishes.
#[test]
fn known_constraints_reject_mismatched_reads() {
    for (first, second) in [
        // Missing the logged local reward.
        (
            Frame::Names(names(&[
                entry("Vasto Prime Stock"),
                entry("Burston Prime Receiver"),
            ])),
            Frame::Names(names(&[
                entry("Perigale Prime Receiver"),
                entry("Vasto Prime Stock"),
            ])),
        ),
        // Rendered count 1 vs the logged count 2.
        (
            Frame::Names(names(&[entry("Perigale Prime Receiver")])),
            Frame::Names(names(&[
                entry("Perigale Prime Receiver"),
                entry("Vasto Prime Stock"),
            ])),
        ),
    ] {
        let coordination = coordination(vec![first, second]);
        let mut recognition = recognition(&coordination);
        recognition.observe(&baseline(&[EARLY_RELIC]));
        recognition.observe(&choices_ready(
            2,
            Some("/Lotus/StoreItems/Types/Recipes/Weapons/PerigalePrimeReceiverComponent"),
        ));
        let deadline = Instant::now() + Duration::from_secs(5);
        // The mismatch must be withheld: it may surface as an explicit failure update or be
        // suppressed inside the fast retry window, but it must never publish. Waiting for at
        // least one non-accepted poll before the valid read proves the first frame did not
        // publish; the name assertion below proves what published was the valid frame.
        let mut saw_withheld = false;
        loop {
            let update = recognition.poll();
            if let Some(recognized) = update.recognized {
                assert_eq!(
                    card_names(&recognized),
                    names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]),
                    "unexpected accepted read"
                );
                break;
            }
            saw_withheld = true;
            if Instant::now() >= deadline {
                panic!("no valid read published after the rejection");
            }
            std::thread::yield_now();
        }
        assert!(saw_withheld, "the mismatched read must be observed");
    }
}

/// Opens a screen on `relic` whose first capture is held until EE.log has named the local
/// player's reward at `local_path`, so every read after it is judged against that reward. The
/// next read shows `missing`, which lacks it, and the one after shows `showing`. Returns the
/// first read that publishes.
fn first_read_published_after_the_logged_reward(
    relic: &str,
    local_path: &str,
    missing: &[&str],
    showing: &[&str],
) -> Vec<String> {
    let frame = |cards: &[&str]| Frame::Names(cards.iter().map(|&card| card.to_owned()).collect());
    let coordination = coordination(vec![
        Frame::Gated(Box::new(Frame::Blank)),
        frame(missing),
        frame(showing),
    ]);
    let mut gate = GateGuard(Some(coordination.stack_gate()));
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[relic]));
    wait_for_capture(&coordination, 1);
    recognition.observe(&choices_ready(2, Some(local_path)));
    gate.release();
    let published = card_names(&drain_recognized(&mut recognition));
    recognition.shutdown();
    published
}

/// A squad whose relics WFCD lists with no rewards has no pool, and the card for the local
/// player's reward is named from the catalogue alone. A read without it is still withheld.
#[test]
fn a_read_missing_the_logged_reward_is_withheld_when_no_relic_resolved() {
    let published = first_read_published_after_the_logged_reward(
        REWARDLESS_RELIC,
        "/Lotus/StoreItems/Types/Recipes/Weapons/PerigalePrimeReceiverComponent",
        &["Vasto Prime Stock", "Burston Prime Receiver"],
        &["Perigale Prime Receiver", "Vasto Prime Stock"],
    );
    assert_eq!(published, ["Perigale Prime Receiver", "Vasto Prime Stock"]);
}

/// EE.log names a blueprint reward by its recipe path. The pool's entry for "Perigale Prime
/// Blueprint" carries the weapon's path, so the log's path was matched to no reward and a read
/// that misread the blueprint card published.
#[test]
fn a_read_missing_a_logged_blueprint_is_withheld() {
    let published = first_read_published_after_the_logged_reward(
        BLUEPRINT_RELIC,
        "/Lotus/StoreItems/Types/Recipes/Weapons/PerigalePrimeBlueprint",
        &["Vasto Prime Stock", "Perigale Prime Receiver"],
        &["Perigale Prime Blueprint", "Vasto Prime Stock"],
    );
    assert_eq!(published, ["Perigale Prime Blueprint", "Vasto Prime Stock"]);
}

/// The catalogue names the logged item "Kuva" and the card names the stack the relic drops,
/// "1200X Kuva". Both are the same reward, so the read that shows it publishes.
#[test]
fn a_stacked_card_satisfies_the_logged_item() {
    let published = first_read_published_after_the_logged_reward(
        REQUIEM_RELIC,
        "/Lotus/StoreItems/Types/Items/MiscItems/Kuva",
        &["Vasto Prime Stock", "Perigale Prime Receiver"],
        &["1200X Kuva", "Vasto Prime Stock"],
    );
    assert_eq!(published, ["1200X Kuva", "Vasto Prime Stock"]);
}

#[test]
fn a_relic_table_that_arrives_mid_session_resolves_the_active_baseline() {
    let coordination = coordination(vec![Frame::Names(names(&[
        entry("Citrine Prime Chassis Blueprint"),
        entry("Corufell Prime Receiver"),
    ]))]);
    let mut recognition = recognition(&coordination);
    let unknown = "/Lotus/Types/Game/Projections/T4VoidProjectionStyanaxPrimeA21".to_owned();

    // The table in hand has never heard of the relic, so there is nothing to constrain a card.
    recognition.observe(&baseline(&["/OtherUnknownProjection"]));
    recognition.observe(&baseline(&[unknown.as_str()]));
    std::thread::sleep(Duration::from_millis(120));
    let _ = recognition.poll();
    assert_eq!(
        coordination.captures.load(Ordering::Acquire),
        0,
        "the table in hand cannot name the relic, so the reader waits"
    );
    assert_eq!(
        recognition.candidates().len(),
        0,
        "an unknown relic resolves to no candidates"
    );

    // A newer table arrives that knows the relic.
    recognition.replace_relic_table(relics_with_citrine());
    wait_for_capture(&coordination, 1);
    let update = drain_recognized(&mut recognition);
    assert_eq!(
        card_names(&update),
        names(&[
            entry("Citrine Prime Chassis Blueprint"),
            entry("Corufell Prime Receiver"),
        ]),
        "the newer table must name the cards the squad's relics can drop"
    );
    recognition.shutdown();
}

#[test]
fn closing_while_the_factory_is_blocked_does_not_start_a_capture() {
    let coordination = coordination(vec![Frame::Blank]);
    let (enter_tx, enter_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (drop_tx, drop_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let factory = Arc::clone(&coordination);
    let mut recognition = RewardRecognition::new(
        Some(catalog()),
        Some(relics()),
        rewards(),
        timing(),
        move || {
            enter_tx.send(()).unwrap();
            release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            ScriptedSource {
                coordination: Arc::clone(&factory),
                drop_signal: Some(drop_tx.clone()),
            }
        },
    );
    let mut gate = GateGuard(Some(release_tx));
    recognition.observe(&baseline(&[EARLY_RELIC]));
    enter_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    recognition.close();
    recognition.replace_relic_table(relics_with_citrine());
    gate.release();
    drop_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(coordination.captures.load(Ordering::Acquire), 0);
    assert!(recognition.poll().recognized.is_none());
}

#[test]
fn an_unspent_token_cannot_publish_after_an_undrained_reordering() {
    let cards = names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]);
    let (coordination, gates) = gated_frames(vec![
        Frame::Names(cards.clone()),
        Frame::Names(cards.iter().rev().cloned().collect()),
        Frame::Names(cards.clone()),
    ]);
    let mut recognition = recognition(&coordination);
    let mut gates = gates;
    recognition.observe(&baseline(&[EARLY_RELIC]));
    finish_frame(&coordination, &mut gates, 1);
    let old = recognition.poll().recognized.unwrap().publication;
    finish_frame(&coordination, &mut gates, 2);
    finish_frame(&coordination, &mut gates, 3);
    assert!(!old.publish(|| panic!("the first appearance returned")));
    let latest = recognition.poll().recognized.unwrap();
    assert_eq!(card_names(&latest), cards);
    assert!(latest.publication.publish(|| {}));
    assert!(!old.if_current(|| panic!("applied prices across a reordering")));
}

#[test]
fn a_fast_retry_timeout_cannot_erase_gone_or_rearm_the_old_token() {
    let cards = names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]);
    let (coordination, gates) = gated_frames(vec![
        Frame::Names(cards.clone()),
        Frame::Blank,
        Frame::Blank,
        Frame::Blank,
        Frame::Blank,
        Frame::Names(cards),
    ]);
    let mut recognition = recognition(&coordination);
    let mut gates = gates;
    recognition.observe(&baseline(&[EARLY_RELIC]));
    finish_frame(&coordination, &mut gates, 1);
    let old = recognition.poll().recognized.unwrap().publication;
    finish_frame(&coordination, &mut gates, 2);
    finish_frame(&coordination, &mut gates, 3);

    recognition.observe(&choices_ready(2, None));
    finish_frame(&coordination, &mut gates, 4);
    // Let the first retry return a blank after its window expires. The worker reports the
    // timeout before entering capture six, while Gone is still waiting for its first drain.
    std::thread::sleep(timing().retry_deadline);
    finish_frame(&coordination, &mut gates, 5);
    assert!(recognition.poll().hide);
    assert!(recognition.poll().failure.is_some());
    finish_frame(&coordination, &mut gates, 6);
    let recovered = recognition.poll().recognized.unwrap().publication;
    assert!(!old.publish(|| panic!("retired token published the recovery")));
    assert!(recovered.publish(|| {}));
}

#[test]
fn refreshing_during_capture_retires_the_old_read_without_another_baseline() {
    let old = names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]);
    let new = names(&[entry("Corufell Prime Receiver"), entry("Vasto Prime Stock")]);
    let (coordination, gates) = gated_frames(vec![Frame::Names(old), Frame::Names(new.clone())]);
    let mut recognition = recognition(&coordination);
    let mut gates = gates;
    recognition.observe(&baseline(&[EARLY_RELIC]));
    wait_for_capture(&coordination, 1);
    let updated = RELICS_JSON.replace("Perigale Prime Receiver", "Corufell Prime Receiver");
    recognition.replace_relic_table(RelicRewardIndex::from_wfcd_json(updated.as_bytes()).unwrap());
    assert_eq!(names(&recognition.pool_entries()), new);
    finish_frame(&coordination, &mut gates, 1);
    assert!(recognition.poll().recognized.is_none());
    finish_frame(&coordination, &mut gates, 2);
    assert_eq!(card_names(&recognition.poll().recognized.unwrap()), new);
}

#[test]
fn a_table_refresh_cannot_reopen_or_resume_capture() {
    let cards = names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]);
    for closed in [true, false] {
        let coordination = coordination(vec![Frame::Names(cards.clone())]);
        let (tx, rx) = mpsc::channel();
        *coordination.capture_started.lock().unwrap() = tx;
        let mut recognition = recognition(&coordination);
        recognition.observe(&baseline(&[
            "/Lotus/Types/Game/Projections/T4VoidProjectionStyanaxPrimeA21",
        ]));
        if closed {
            recognition.close();
        } else {
            recognition.suspend();
        }
        recognition.replace_relic_table(relics_with_citrine());
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        if closed {
            assert!(recognition.pool_entries().is_empty());
        } else {
            recognition.resume();
            assert_eq!(card_names(&drain_recognized(&mut recognition)), cards);
        }
    }
}

/// `ChoicesReady`'s card count outranks the `ResponsesComplete` roster size:
/// a read matching the roster but not the rendered count must not publish.
#[test]
fn choices_ready_count_outranks_the_roster_size() {
    let coordination = coordination(vec![
        Frame::Names(names(&[
            entry("Perigale Prime Receiver"),
            entry("Vasto Prime Stock"),
            entry("Burston Prime Receiver"),
            entry("Forma Blueprint"),
        ])),
        Frame::Names(names(&[
            entry("Perigale Prime Receiver"),
            entry("Vasto Prime Stock"),
        ])),
    ]);
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    recognition.observe(&RewardLogEvent::ResponsesComplete {
        responders: vec![
            "de1e7ed00000000000000005".into(),
            "de1e7ed0000000000000000a".into(),
            "de1e7ed0000000000000000f".into(),
            "de1e7ed00000000000000010".into(),
        ],
        screen_order: vec![
            "de1e7ed00000000000000005".into(),
            "de1e7ed0000000000000000a".into(),
            "de1e7ed0000000000000000f".into(),
            "de1e7ed00000000000000010".into(),
        ],
        local_reward_path: None,
        local_identity: None,
    });
    recognition.observe(&choices_ready(2, None));
    let update = drain_recognized(&mut recognition);
    assert_eq!(
        card_names(&update),
        names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]),
        "the roster's size must not outrank ChoicesReady's rendered count"
    );
    recognition.shutdown();
}

/// A screen that has already gone stops the reader instead of grinding retries
/// on the monitor thread: close is prompt and no later result is delivered.
#[test]
fn close_is_prompt_while_a_capture_is_still_in_flight() {
    let coordination = coordination(vec![Frame::Gated(Box::new(Frame::Names(names(&[
        entry("Perigale Prime Receiver"),
        entry("Vasto Prime Stock"),
    ]))))]);
    let mut guard = GateGuard(Some(coordination.stack_gate()));
    let (dropped_tx, dropped_rx) = mpsc::channel();
    *coordination.dropped.lock().unwrap() = dropped_tx;

    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    wait_for_capture(&coordination, 1);

    let started = Instant::now();
    recognition.observe(&RewardLogEvent::Closed); // must not join or wait on the worker
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "observe(Closed) blocked on the in-flight capture"
    );
    guard.release();
    dropped_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(recognition.poll().recognized.is_none());
    recognition.shutdown();
}

/// A transient process loss must not blind the fissure: suspend retires in-flight work and
/// pauses capture without clearing the pool, and resume publishes against the preserved pool.
/// Baselines are one-shot log lines, so clearing on every absence would be unrecoverable.
#[test]
fn suspend_preserves_the_pool_across_a_transient_process_loss() {
    let coordination = coordination(vec![Frame::Names(names(&[
        entry("Perigale Prime Receiver"),
        entry("Vasto Prime Stock"),
    ]))]);
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    // A discovery blip while no screen is up: nothing captured yet, pool preserved.
    recognition.suspend();
    recognition.suspend(); // idempotent: repeated absence ticks do no further work
    assert_eq!(recognition.pool_entries().len(), 2);
    recognition.resume();
    let update = drain_recognized(&mut recognition);
    assert_eq!(
        card_names(&update),
        names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")])
    );
    recognition.shutdown();
}

/// The fifth-review bugs: at cold start (no session, epoch 0) suspend must not bump the
/// epoch, or it would carry resolved-epoch 0 to a live value -- suppressing the first
/// fissure's reads as duplicates -- and arm a 45-minute watch for a session that never
/// opened, parking recognition at its expiry. Suspend before any baseline, then verify the
/// very first screen publishes normally.
#[test]
fn suspend_at_cold_start_does_not_suppress_the_first_screen() {
    let coordination = coordination(vec![Frame::Names(names(&[
        entry("Perigale Prime Receiver"),
        entry("Vasto Prime Stock"),
    ]))]);
    let mut recognition = recognition(&coordination);
    // Game absent at launch: monitor suspends before any baseline opened a session.
    recognition.suspend();
    recognition.suspend(); // idempotent
    recognition.resume();
    // The first fissure's baseline opens epoch 1 for the first time.
    recognition.observe(&baseline(&[EARLY_RELIC]));
    let update = drain_recognized(&mut recognition);
    assert_eq!(
        card_names(&update),
        names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]),
        "the first screen after a cold-start suspend must publish, not be dropped as a duplicate"
    );
    recognition.shutdown();
}

/// The close-discard regression: a result that is in flight (or queued) when
/// the screen closes must never be delivered to the consumer.
#[test]
fn close_discards_an_undelivered_reward_read() {
    let cards = names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]);
    let (coordination, gates) = gated_frames(vec![Frame::Names(cards)]);
    let mut recognition = recognition(&coordination);
    let mut gates = gates;
    recognition.observe(&baseline(&[EARLY_RELIC]));
    finish_frame(&coordination, &mut gates, 1);
    recognition.close();
    assert!(recognition.poll().recognized.is_none());
}

/// One blank read mid-screen must not close the overlay; two consecutive
/// misses after the screen was found must. Both misses are gated so the test
/// observes each delivery in order instead of racing the worker's cadence.
#[test]
fn two_misses_close_the_screen_without_a_one_blank_flicker() {
    let coordination = coordination(vec![
        Frame::Names(names(&[
            entry("Perigale Prime Receiver"),
            entry("Vasto Prime Stock"),
        ])),
        Frame::Gated(Box::new(Frame::Blank)),
        Frame::Gated(Box::new(Frame::Blank)),
    ]);
    let mut first_miss = GateGuard(Some(coordination.stack_gate()));
    let mut second_miss = GateGuard(Some(coordination.stack_gate()));
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    let update = drain_recognized(&mut recognition);
    assert_eq!(
        card_names(&update),
        names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")])
    );

    // First miss: a failure update, but the overlay must not hide. The worker is
    // parked on the second gate afterwards, so the failure stays observable.
    first_miss.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_first_miss = false;
    while Instant::now() < deadline {
        let update = recognition.poll();
        assert!(!update.hide, "one blank read must not close the overlay");
        if update.failure.is_some() {
            saw_first_miss = true;
            break;
        }
        std::thread::yield_now();
    }
    assert!(saw_first_miss, "the first blank read was never reported");

    // Second miss: the screen is gone.
    second_miss.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let update = recognition.poll();
        if update.hide {
            break;
        }
        if Instant::now() >= deadline {
            panic!("two misses never hid the screen");
        }
        std::thread::yield_now();
    }
    recognition.shutdown();
}

/// A screen that goes unreadable and then comes back must show again. The cards were forgotten
/// when it reported gone, so the recovered read is not a duplicate -- and the publication gate,
/// which is one-shot per epoch, must have been retired too, or the second show would be declined.
#[test]
fn a_recovered_read_reshows_the_overlay_after_an_unreadable_stretch() {
    let cards = names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]);
    let coordination = coordination(vec![
        Frame::Names(cards.clone()),
        Frame::Gated(Box::new(Frame::Blank)),
        Frame::Gated(Box::new(Frame::Blank)),
        Frame::Gated(Box::new(Frame::Names(cards.clone()))),
    ]);
    let mut first_miss = GateGuard(Some(coordination.stack_gate()));
    let mut second_miss = GateGuard(Some(coordination.stack_gate()));
    let mut recovered = GateGuard(Some(coordination.stack_gate()));
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));

    let update = drain_recognized(&mut recognition);
    assert_eq!(card_names(&update), cards);
    assert!(
        update.publication.publish(|| {}),
        "the first read must publish"
    );

    first_miss.release();
    second_miss.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if recognition.poll().hide {
            break;
        }
        if Instant::now() >= deadline {
            panic!("two unreadable reads never reported the screen gone");
        }
        std::thread::yield_now();
    }

    // The screen is back with the same cards. Same epoch, same names -- only the gate and the
    // forgotten card set stand between this read and a second show.
    recovered.release();
    let update = drain_recognized(&mut recognition);
    assert_eq!(
        card_names(&update),
        cards,
        "a recovered read must publish the same cards again"
    );
    assert!(
        update.publication.publish(|| {}),
        "a recovered read must be able to show the overlay again"
    );
    recognition.shutdown();
}

/// Cards the log's own constraints reject prove the screen is up: they were read. A refusal is
/// therefore not a miss, and two of them must not report a live screen as closed.
///
/// The screen has to be recognized first. A screen that was never read has nothing to close, so
/// the miss counter never runs and the test would pass whatever the refusal counted as.
#[test]
fn a_refused_read_is_not_a_closed_screen() {
    let read = names(&[entry("Vasto Prime Stock"), entry("Burston Prime Receiver")]);
    // The first frame carries no constraint, so it is published and the screen counts as found.
    // The second repeats, so every read from here on is the same screen and stays refused. A
    // script that ran out would read blank, and a blank screen is a different case: it is the
    // screen going away.
    let coordination = coordination(vec![
        Frame::Gated(Box::new(Frame::Names(read.clone()))),
        Frame::Names(read),
    ]);
    let mut recognition = recognition(&coordination);
    let mut gate = GateGuard(Some(coordination.stack_gate()));
    recognition.observe(&baseline(&[EARLY_RELIC]));
    wait_for_capture(&coordination, 1);
    gate.release();
    drain_recognized(&mut recognition);

    // The local player's reward is a Perigale receiver, so every read from here on is refused.
    recognition.observe(&choices_ready(
        2,
        Some("/Lotus/StoreItems/Types/Recipes/Weapons/PerigalePrimeReceiverComponent"),
    ));

    let deadline = Instant::now() + Duration::from_millis(600);
    let mut saw_failure = false;
    while Instant::now() < deadline {
        let update = recognition.poll();
        assert!(
            !update.hide,
            "a refused read must never report the screen as closed"
        );
        saw_failure |= update.failure.is_some();
        std::thread::yield_now();
    }
    assert!(
        saw_failure,
        "the refusal must still be reported as a diagnosis"
    );
    recognition.shutdown();
}

/// The log's card count outranks the read. A screen read at the wrong width is refused for the
/// same reason, so it must not count as a miss either.
///
/// As with the refused read, the screen is recognized first: a screen that was never read has
/// nothing to close, so the miss counter would never run.
#[test]
fn a_size_refused_read_is_not_a_closed_screen() {
    let read = names(&[entry("Vasto Prime Stock"), entry("Burston Prime Receiver")]);
    // The first frame carries no constraint, so it is published and the screen counts as found.
    // The second repeats, so every read from here on is the same screen and stays refused. A
    // script that ran out would read blank, and a blank screen is a different case: it is the
    // screen going away.
    let coordination = coordination(vec![
        Frame::Gated(Box::new(Frame::Names(read.clone()))),
        Frame::Names(read),
    ]);
    let mut recognition = recognition(&coordination);
    let mut gate = GateGuard(Some(coordination.stack_gate()));
    recognition.observe(&baseline(&[EARLY_RELIC]));
    wait_for_capture(&coordination, 1);
    gate.release();
    drain_recognized(&mut recognition);

    // Three cards were played; this screen reads two.
    recognition.observe(&choices_ready(3, None));

    let deadline = Instant::now() + Duration::from_millis(600);
    let mut saw_failure = false;
    while Instant::now() < deadline {
        let update = recognition.poll();
        assert!(
            !update.hide,
            "a wrong-width read must never report the screen as closed"
        );
        saw_failure |= update.failure.is_some();
        std::thread::yield_now();
    }
    assert!(
        saw_failure,
        "the refusal must still be reported as a diagnosis"
    );
    recognition.shutdown();
}

/// A suspend between two screens must not carry the old epoch's resolved mark into the new one,
/// or the second screen's read would be dropped as a duplicate forever.
#[test]
fn a_suspend_and_resume_between_two_screens_still_shows_the_second_read() {
    let cards = names(&[entry("Perigale Prime Receiver"), entry("Vasto Prime Stock")]);
    let coordination = coordination(vec![Frame::Names(cards.clone())]);
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    let first = drain_recognized(&mut recognition);
    assert_eq!(card_names(&first), cards);

    // The game process vanishes and returns between missions.
    recognition.suspend();
    recognition.resume();

    let second = drain_recognized(&mut recognition);
    assert_eq!(
        card_names(&second),
        cards,
        "the next screen must show its own read, not inherit the last screen's suppression"
    );
    assert!(
        second.publication.publish(|| {}),
        "the next screen must publish afresh"
    );
    recognition.shutdown();
}

/// `shutdown` joins the worker and waits for the capture-thread source to be
/// destroyed, even when a capture is in flight when it is requested.
#[test]
fn shutdown_joins_the_in_flight_capture_destruction() {
    let coordination = coordination(vec![Frame::Gated(Box::new(Frame::Names(names(&[
        entry("Perigale Prime Receiver"),
        entry("Vasto Prime Stock"),
    ]))))]);
    let mut guard = GateGuard(Some(coordination.stack_gate()));
    let (dropped_tx, dropped_rx) = mpsc::channel();
    *coordination.dropped.lock().expect("drop lock") = dropped_tx;

    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    wait_for_capture(&coordination, 1);

    let (shutdown_started_tx, shutdown_started_rx) = mpsc::channel();
    let (shutdown_done_tx, shutdown_done_rx) = mpsc::channel();
    let mut recognition_on_thread = recognition;
    let shutdown_thread = std::thread::spawn(move || {
        shutdown_started_tx
            .send(())
            .expect("test thread is listening");
        recognition_on_thread.shutdown();
        shutdown_done_tx.send(()).expect("test thread is listening");
    });
    shutdown_started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("shutdown thread started");
    guard.release();
    shutdown_done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("shutdown joined the worker");
    shutdown_thread.join().expect("shutdown thread joined");

    // The drop happened on the worker thread before shutdown returned: the
    // source's destructor signalled within the join window.
    assert!(
        dropped_rx.recv_timeout(Duration::from_secs(1)).is_ok(),
        "shutdown must wait for the in-flight source to be destroyed"
    );
}

#[test]
fn only_changes_in_ordered_names_publish_a_new_set() {
    let a = names(&[entry("Vasto Prime Stock"), entry("Perigale Prime Receiver")]);
    let reversed = a.iter().rev().cloned().collect::<Vec<_>>();
    let wider = [a.clone(), vec!["Forma Blueprint".to_owned()]].concat();
    let (coordination, gates) = gated_frames(vec![
        Frame::Names(a.clone()),
        Frame::Cards(a.iter().map(|name| (name.clone(), 0.81)).collect()),
        Frame::Names(reversed.clone()),
        Frame::Names(a.clone()),
        Frame::Names(wider.clone()),
    ]);
    let mut recognition = recognition(&coordination);
    let mut gates = gates;
    recognition.observe(&baseline(&[EARLY_RELIC]));
    finish_frame(&coordination, &mut gates, 1);
    let first = recognition.poll().recognized.unwrap().publication;
    assert!(first.publish(|| {}));
    finish_frame(&coordination, &mut gates, 2);
    assert!(recognition.poll().recognized.is_none());
    assert!(first.if_current(|| {}));
    for (frame, expected) in [(3, reversed), (4, a), (5, wider)] {
        finish_frame(&coordination, &mut gates, frame);
        assert!(!first.if_current(|| panic!("updated prices for a superseded set")));
        let next = recognition.poll().recognized.unwrap();
        assert_eq!(card_names(&next), expected);
        assert!(next.publication.publish(|| {}));
        assert!(next.publication.if_current(|| {}));
    }
}

#[test]
fn an_unspent_token_can_be_reissued_for_a_fresh_read_of_the_same_cards() {
    let cards = names(&[entry("Vasto Prime Stock"), entry("Perigale Prime Receiver")]);
    let (coordination, gates) = gated_frames((0..3).map(|_| Frame::Names(cards.clone())).collect());
    let mut recognition = recognition(&coordination);
    let mut gates = gates;
    recognition.observe(&baseline(&[EARLY_RELIC]));
    finish_frame(&coordination, &mut gates, 1);
    let old = recognition.poll().recognized.unwrap().publication;
    recognition.observe(&choices_ready(2, None));
    assert!(!old.publish(|| panic!("published expired evidence")));
    finish_frame(&coordination, &mut gates, 2);
    assert!(recognition.poll().recognized.is_none());
    finish_frame(&coordination, &mut gates, 3);
    let current = recognition.poll().recognized.unwrap().publication;
    assert!(current.publish(|| {}));
    assert!(!old.if_current(|| panic!("unpublished token applied prices")));
    recognition.observe(&choices_ready(2, None));
    assert!(current.if_current(|| {}));
    assert!(current.if_current(|| {}));
    recognition.suspend();
    assert!(!current.if_current(|| panic!("suspended set applied prices")));
}

#[test]
fn delayed_drain_preserves_gone_before_recovery_and_discards_preceding_cards() {
    let a = names(&[entry("Vasto Prime Stock"), entry("Perigale Prime Receiver")]);
    let b = names(&[entry("Burston Prime Receiver"), entry("Forma Blueprint")]);
    for recover_before_drain in [false, true] {
        let (coordination, gates) = gated_frames(vec![
            Frame::Names(a.clone()),
            Frame::Names(b.clone()),
            Frame::Blank,
            Frame::Blank,
            Frame::Blank,
            Frame::Names(a.clone()),
        ]);
        let mut recognition = recognition(&coordination);
        let mut gates = gates;
        recognition.observe(&baseline(&[EARLY_RELIC]));
        finish_frame(&coordination, &mut gates, 1);
        let first = recognition.poll().recognized.unwrap().publication;
        assert!(first.publish(|| {}));
        for frame in 2..=5 {
            finish_frame(&coordination, &mut gates, frame);
        }
        if recover_before_drain {
            finish_frame(&coordination, &mut gates, 6);
        }
        let gone = recognition.poll();
        assert!(gone.hide);
        assert!(gone.recognized.is_none());
        if !recover_before_drain {
            assert!(recognition.poll().recognized.is_none());
            finish_frame(&coordination, &mut gates, 6);
        }
        let recovered = recognition.poll().recognized.unwrap();
        assert_eq!(card_names(&recovered), a);
        assert!(recovered.publication.publish(|| {}));
        assert!(!first.if_current(|| panic!("old appearance applied prices after recovery")));
        recognition.close();
        assert!(
            !recovered
                .publication
                .if_current(|| panic!("closed set applied prices"))
        );
    }
}

#[test]
fn a_legible_refusal_interrupts_consecutive_blank_reads() {
    let cards = names(&[entry("Vasto Prime Stock"), entry("Perigale Prime Receiver")]);
    let (coordination, gates) = gated_frames(vec![
        Frame::Names(cards.clone()),
        Frame::Blank,
        Frame::Names([cards, vec!["Forma Blueprint".to_owned()]].concat()),
        Frame::Blank,
        Frame::Blank,
    ]);
    let mut recognition = recognition(&coordination);
    let mut gates = gates;
    recognition.observe(&choices_ready(2, None));
    recognition.observe(&baseline(&[EARLY_RELIC]));
    finish_frame(&coordination, &mut gates, 1);
    let first = recognition.poll().recognized.unwrap().publication;
    assert!(first.publish(|| {}));
    for frame in 2..=4 {
        finish_frame(&coordination, &mut gates, frame);
        assert!(!recognition.poll().hide);
        assert!(first.if_current(|| {}));
    }
    finish_frame(&coordination, &mut gates, 5);
    assert!(!first.if_current(|| panic!("updated prices after Gone")));
    assert!(recognition.poll().hide);
}

/// A publication token from the current screen publishes exactly once; the
/// same token declines a duplicate effect, and a token from a retired screen
/// always declines -- current versus retired publication tokens.
#[test]
fn publication_gate_accepts_the_current_token_and_declines_retired_duplicates() {
    let coordination = coordination(vec![Frame::Names(names(&[
        entry("Perigale Prime Receiver"),
        entry("Vasto Prime Stock"),
    ]))]);
    let mut recognition = recognition(&coordination);
    recognition.observe(&baseline(&[EARLY_RELIC]));
    let current = drain_recognized(&mut recognition);

    let first_effect = Arc::new(AtomicUsize::new(0));
    assert!(
        current.publication.publish(|| {
            first_effect.fetch_add(1, Ordering::AcqRel);
        }),
        "the current token must publish"
    );
    assert_eq!(first_effect.load(Ordering::Acquire), 1);
    assert!(
        !current.publication.publish(|| {
            first_effect.fetch_add(1, Ordering::AcqRel);
        }),
        "the same publication must not run a second effect"
    );
    assert_eq!(
        first_effect.load(Ordering::Acquire),
        1,
        "duplicate effect ran"
    );

    // Closing the screen and opening the next fissure retires the old
    // token: its effect must decline even though the caller still holds it.
    recognition.close();
    recognition.observe(&baseline(&[LATER_RELIC]));
    let next = drain_recognized(&mut recognition);
    let retired_effect = Arc::new(AtomicUsize::new(0));
    assert!(
        !current.publication.publish(|| {
            retired_effect.fetch_add(1, Ordering::AcqRel);
        }),
        "a token from a retired screen must decline"
    );
    assert_eq!(retired_effect.load(Ordering::Acquire), 0);
    assert!(
        next.publication.publish(|| {
            retired_effect.fetch_add(1, Ordering::AcqRel);
        }),
        "the new screen's token must publish"
    );
    assert_eq!(retired_effect.load(Ordering::Acquire), 1);
    recognition.shutdown();
}

#[test]
fn closing_serializes_with_initial_and_delayed_presentation_effects() {
    for initial in [true, false] {
        let coordination = coordination(vec![Frame::Names(names(&[
            entry("Perigale Prime Receiver"),
            entry("Vasto Prime Stock"),
        ]))]);
        let mut recognition = recognition(&coordination);
        recognition.observe(&baseline(&[EARLY_RELIC]));
        let token = drain_recognized(&mut recognition).publication;
        if !initial {
            assert!(token.publish(|| {}));
        }
        let (entered, effect_started) = mpsc::channel();
        let (release, finish_effect) = mpsc::channel();
        let guard = std::thread::spawn(move || {
            let effect = || {
                entered.send(()).unwrap();
                finish_effect.recv_timeout(Duration::from_secs(5)).unwrap();
            };
            if initial {
                token.publish(effect)
            } else {
                token.if_current(effect)
            }
        });
        effect_started.recv_timeout(Duration::from_secs(5)).unwrap();
        let (closing, start_close) = mpsc::channel();
        let (closed, finish_close) = mpsc::channel();
        let close = std::thread::spawn(move || {
            closing.send(()).unwrap();
            recognition.close();
            closed.send(()).unwrap();
        });
        start_close.recv_timeout(Duration::from_secs(5)).unwrap();
        let premature = finish_close.recv_timeout(Duration::from_millis(100));
        release.send(()).unwrap();
        assert!(guard.join().unwrap());
        close.join().unwrap();
        assert_eq!(premature, Err(mpsc::RecvTimeoutError::Timeout));
        assert!(finish_close.try_recv().is_ok());
    }
}

/// A published read records the pool it was matched against at a level a
/// stable build keeps (Info or below), naming the relics, the pool size and
/// each card's score, so a weak read is visible in a user's log. The assertion
/// is built on the public interface (`pool_entries`) and only checks for the
/// presence of a concise provenance line, never raw wording.
#[test]
fn a_recognized_read_logs_its_pool_provenance() {
    let coordination = coordination(vec![Frame::Cards(vec![
        ("Perigale Prime Receiver".to_owned(), 1.0),
        ("Vasto Prime Stock".to_owned(), 0.42),
    ])]);
    let mut recognition = recognition(&coordination);
    let provenance = capture_log(|| {
        recognition.observe(&baseline(&[EARLY_RELIC]));
        let _ = drain_recognized(&mut recognition);
        names(&recognition.pool_entries());
    });
    // Other tests in this binary publish concurrently with the same card names; disambiguate
    // by this test's relic, pool size and weak score rather than taking the first provenance line.
    let pool_line = provenance.iter().find(|(_, line)| {
        line.contains("Perigale Prime Receiver")
            && line.contains("pool=2")
            && line.contains("T1VoidProjectionEarlyBronze")
            && line.contains("0.42")
    });
    let (level, line) =
        pool_line.expect("a published read must log its pool provenance and each card's score");
    assert!(
        *level <= log::Level::Info,
        "pool provenance must survive a stable build's file filter: {line}"
    );
    recognition.shutdown();
}

// Pool provenance logging recorder: replaces the binary-wide logger once so
// tests in this file can name the level and the pool size without asserting
// wording. Tests outside this file that log at Info or below are unaffected
// in behaviour; the old `RelicPool` recorder did the same.
static LINES: Mutex<Vec<(log::Level, String)>> = Mutex::new(Vec::new());
static INSTALL: std::sync::Once = std::sync::Once::new();
static SERIAL: Mutex<()> = Mutex::new(());

struct Capture;

impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        LINES
            .lock()
            .expect("lines lock")
            .push((record.level(), record.args().to_string()));
    }
    fn flush(&self) {}
}

fn capture_log(emit: impl FnOnce()) -> Vec<(log::Level, String)> {
    let _serial = SERIAL.lock().expect("serial lock");
    INSTALL.call_once(|| {
        log::set_boxed_logger(Box::new(Capture)).expect("logger installs once");
        log::set_max_level(log::LevelFilter::Debug);
    });
    LINES.lock().expect("lines lock").clear();
    emit();
    LINES.lock().expect("lines lock").clone()
}

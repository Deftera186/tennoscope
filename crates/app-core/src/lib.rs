#![forbid(unsafe_code)]

mod fake_session;

use std::cell::OnceCell;
use std::path::Path;
use std::sync::Arc;

use local_store::{SnapshotMeta, SqliteStore, StoreError};
use serde::Serialize;
use thiserror::Error;
use warframe_acquisition::{
    AcquisitionError, AcquisitionFailure, AcquisitionResult, AcquisitionStage, CatalogIndex,
    CatalogLoadSource, DucatTable, Holdings, MarketPriceCache, MasteryEvidence, MasteryFacts,
    MasteryLedger, PriceTable, StageState,
};
use warframe_domain::{
    CatalogItem, Category, Collection, DomainError, InventoryEntry, InventorySnapshot,
    KioskMastery, MasteryMark, RewardAdvisor, RewardCandidate, RewardView,
};
use warframe_market::{CredentialBacking, MarketItems, MarketOrder, OrderKind};
use warframe_status::Presence;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("local store operation failed: {0}")]
    Store(#[from] StoreError),
    #[error("invalid application fixture data: {0}")]
    Domain(#[from] DomainError),
    #[error("backend health message must not be blank")]
    BlankHealthMessage,
}

pub struct AppCore {
    store: SqliteStore,
    reward: RewardView,
    health: HealthView,
    prices: Option<Arc<PriceTable>>,
    ducats: Option<Arc<DucatTable>>,
    live: Option<MarketPriceCache>,
    pricing: Option<PricingProgress>,
    market_account: MarketAccountView,
    listing_items: Option<Arc<MarketItems>>,
    listable: OnceCell<Vec<String>>,
    presence: PresenceView,
    mastery_catalog: Option<Arc<CatalogIndex>>,
    mastery_facts: Option<MasteryFacts>,
    /// Whether the installed access mode reads the inventory. Companion and Overlay show a
    /// saved snapshot and the page calls every row a saved record, so the catalogue padding,
    /// which is a claim about the account as it stands, is only made under a mode that can
    /// stand behind it.
    reads_inventory: bool,
}

/// A snapshot of what mastery marks may say, taken once per overlay publish.
pub struct MasteryView {
    catalog: Option<Arc<CatalogIndex>>,
    holdings: Holdings,
    facts: Option<MasteryFacts>,
}

impl MasteryView {
    pub fn evidence(&self) -> MasteryEvidence {
        if self.facts.is_some() {
            MasteryEvidence::Live
        } else if !self.holdings.is_empty() {
            MasteryEvidence::Saved
        } else {
            MasteryEvidence::None
        }
    }

    /// The mark a reward name carries, or nothing when no catalogue is loaded or the name
    /// is not a mastery part.
    pub fn reward_mark(&self, reward_name: &str) -> Option<MasteryMark> {
        let catalog = self.catalog.as_deref()?;
        MasteryLedger::new(catalog, &self.holdings, self.facts.as_ref()).reward_mark(reward_name)
    }

    /// The strip a kiosk tile carries, or nothing without live facts or for mastered parts.
    pub fn kiosk_mastery(&self, part_name: &str) -> Option<KioskMastery> {
        let catalog = self.catalog.as_deref()?;
        MasteryLedger::new(catalog, &self.holdings, self.facts.as_ref()).kiosk_mastery(part_name)
    }
}

pub trait AcquisitionPort {
    fn refresh(&self) -> InventoryRefreshOutcome;
}

#[derive(Clone)]
pub enum InventoryRefreshOutcome {
    Success {
        result: AcquisitionResult,
        meta: SnapshotMeta,
        catalog_source: CatalogLoadSource,
        catalog_fetched_unix: u64,
    },
    AcquisitionFailed(AcquisitionFailure),
    CatalogFailed,
}

impl InventoryRefreshOutcome {
    pub fn success(
        result: AcquisitionResult,
        meta: SnapshotMeta,
        catalog_source: CatalogLoadSource,
        catalog_fetched_unix: u64,
    ) -> Self {
        Self::Success {
            result,
            meta,
            catalog_source,
            catalog_fetched_unix,
        }
    }
    pub fn acquisition_failed(failure: AcquisitionFailure) -> Self {
        Self::AcquisitionFailed(failure)
    }
    pub const fn catalog_failed() -> Self {
        Self::CatalogFailed
    }
}

impl AppCore {
    pub fn in_memory() -> Result<Self, AppError> {
        Self::from_store(SqliteStore::in_memory()?)
    }

    pub fn open(path: &Path) -> Result<Self, AppError> {
        Self::from_store(SqliteStore::open(path)?)
    }

    fn from_store(store: SqliteStore) -> Result<Self, AppError> {
        Ok(Self {
            store,
            reward: RewardAdvisor::advise(Vec::new()),
            health: HealthView::phase_one()?,
            prices: None,
            ducats: None,
            live: None,
            pricing: None,
            market_account: MarketAccountView::unlinked(),
            listing_items: None,
            listable: OnceCell::new(),
            presence: PresenceView::default(),
            mastery_catalog: None,
            mastery_facts: None,
            reads_inventory: false,
        })
    }

    /// The Prime recipe index, once the catalogue has loaded. Held like the price table:
    /// mastery marks join rewards against it on every overlay publish.
    pub fn set_mastery_catalog(&mut self, catalog: Arc<CatalogIndex>) {
        self.mastery_catalog = Some(catalog);
    }

    /// This run's inventory facts: affinity per item and pending foundry builds. A
    /// successful refresh sets them; losing inventory access clears them.
    pub fn set_mastery_facts(&mut self, facts: MasteryFacts) {
        self.mastery_facts = Some(facts);
    }

    pub fn clear_mastery_facts(&mut self) {
        self.mastery_facts = None;
    }

    /// Inventory-backed claims are withheld while the access mode is changing.
    pub fn set_reads_inventory(&mut self, reads_inventory: bool) {
        self.reads_inventory = reads_inventory;
    }

    /// A snapshot of what mastery marks may say, taken once per overlay publish. The
    /// collection loads once here so a reward and a kiosk tile never disagree mid-render.
    pub fn mastery_view(&self) -> Result<MasteryView, AppError> {
        let collection = self.store.load_collection()?;
        Ok(MasteryView {
            catalog: self.mastery_catalog.clone(),
            holdings: Holdings::from_entries(collection.entries()),
            facts: self.mastery_facts.clone(),
        })
    }

    /// The daily price table, once it has loaded. Held rather than passed in on every call
    /// because the view is rebuilt every 2.5 seconds and the table changes once a day.
    pub fn set_collection_prices(&mut self, prices: Arc<PriceTable>) {
        self.prices = Some(prices);
    }

    /// The catalogue's ducat values, once the catalogue has loaded. Held like the price table and
    /// for the same reason: the values move with each new Prime Access, not between renders.
    pub fn set_collection_ducats(&mut self, ducats: Arc<DucatTable>) {
        self.ducats = Some(ducats);
    }

    /// The live price cache, shared with the reward overlay. Cheap to clone and entries expire on
    /// their own, so the collection reads whatever the player last asked warframe.market about,
    /// including anything a relic pool warmed during a mission.
    pub fn set_live_prices(&mut self, live: MarketPriceCache) {
        self.live = Some(live);
    }

    /// How far through a live pricing pass we are, or `None` when none is running.
    ///
    /// Published rather than inferred because the page refresh is the only thing that knows its
    /// own total, and the collection's worth figure moves the whole time it is running. A reader
    /// watching a number climb with nothing to explain it has been given a moving target, not a
    /// valuation.
    pub fn set_pricing_progress(&mut self, pricing: Option<PricingProgress>) {
        self.pricing = pricing;
    }

    /// warframe.market's names for the given collection items, deduplicated.
    ///
    /// Deduplication is not a micro-optimization: a page can hold all four refinements of one
    /// relic, which are one item on warframe.market, and asking four times would spend four
    /// requests to learn the same number.
    pub fn market_names_for(&self, item_ids: &[String]) -> Result<Vec<String>, AppError> {
        let Some(prices) = self.prices.as_ref() else {
            return Ok(Vec::new());
        };
        let collection = self.store.load_collection()?;
        let mut names = collection
            .entries()
            .filter(|entry| item_ids.iter().any(|id| id == entry.item.id.as_str()))
            // A ranked row will not show what comes back (the market answers about rank 0), so
            // asking on its behalf spends a request to learn a number that is then discarded. The
            // unranked row of the same name, where one is owned, still asks for it.
            .filter(|entry| entry.rank.unwrap_or(0) == 0)
            .filter_map(|entry| prices.market_name(&entry.item.name))
            .collect::<Vec<_>>();
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// The daily price table currently backing the collection view, if it has loaded.
    ///
    /// Returned by value (an `Arc` clone) rather than borrowed, so a caller can read it, drop the
    /// runtime lock, and spend a long time (a page's live pricing, ~16 seconds) working from the
    /// copy without holding the lock the 2.5-second view poll also needs.
    pub fn collection_prices(&self) -> Option<Arc<PriceTable>> {
        self.prices.clone()
    }

    /// The health rows as they stand, so a caller can read what a row already says before
    /// overwriting it with something less true.
    pub fn health(&self) -> &HealthView {
        &self.health
    }

    pub fn market_account(&self) -> &MarketAccountView {
        &self.market_account
    }

    /// Replace the presence the screen shows. Set from the socket's committed value, never from
    /// what the switch was moved to: the server is the authority on what other players see.
    pub fn set_presence(&mut self, presence: PresenceView) -> Result<AppView, AppError> {
        self.presence = presence;
        self.current_view()
    }

    /// Replace the account state and say so in the health row.
    pub fn set_market_account(
        &mut self,
        account: MarketAccountView,
        items: Option<Arc<MarketItems>>,
    ) -> Result<AppView, AppError> {
        self.health.market_account = match account.link {
            // Nothing carried forward: with no account linked there is no fetch for a timestamp
            // to describe, and one left behind reads as though a link were still in place.
            LinkState::Unlinked => BackendHealth::idle("No warframe.market account linked", None)?,
            LinkState::NeedsRelink => {
                BackendHealth::degraded("The warframe.market credential was refused")?
            }
            LinkState::Linked => {
                let backing = match account.backing {
                    Some(CredentialBacking::Keyring) => "the OS keyring",
                    _ => "the local database",
                };
                BackendHealth::ready(
                    format!("warframe.market account linked; credential held in {backing}"),
                    account.fetched_at.clone(),
                )?
            }
        };
        self.market_account = account;
        let items = items.filter(|_| self.market_account.link == LinkState::Linked);
        if !self
            .listing_items
            .as_ref()
            .zip(items.as_ref())
            .is_some_and(|(old, new)| Arc::ptr_eq(old, new))
        {
            self.listable.take();
        }
        self.listing_items = items;
        self.current_view()
    }

    /// A fetch failed. The orders already held stay: the list is still true as of when it was
    /// fetched and its age is on the screen, and replacing a slightly old answer with none is not
    /// an improvement.
    pub fn record_market_account_failure(
        &mut self,
        message: impl Into<String>,
    ) -> Result<AppView, AppError> {
        let message = message.into();
        log::warn!("health: market account degraded: {message}");
        let last_success = self.health.market_account.last_success.clone();
        self.health.market_account =
            BackendHealth::new(HealthState::Degraded, message, last_success)?;
        self.current_view()
    }

    /// The stored collection, for a caller that has to join something against it.
    pub fn collection_for_reconciliation(&self) -> Result<Collection, AppError> {
        Ok(self.store.load_collection()?)
    }

    pub fn latest_snapshot_meta(&self) -> Result<Option<SnapshotMeta>, AppError> {
        Ok(self.store.latest_snapshot_meta()?)
    }

    fn replace_collection(
        &mut self,
        snapshot: &InventorySnapshot,
        meta: &SnapshotMeta,
    ) -> Result<(), AppError> {
        self.store.replace_collection(snapshot, meta)?;
        self.listable.take();
        Ok(())
    }

    pub fn current_view(&self) -> Result<AppView, AppError> {
        let collection = self.store.load_collection()?;
        let snapshot = self.store.latest_snapshot_meta()?;
        let mastery = self.mastery_checklist(&collection, snapshot.is_some())?;
        let mut items = collection
            .entries()
            .map(|entry| {
                // Mastery is not ownership. An item at quantity 0 is not in the inventory
                // and must not carry a price or contribute to the collection's worth.
                // Ducats are the exception: they describe the item, not a sale the player
                // could make, and the number on a missing part is what tells the player
                // which relic reward to take.
                if entry.quantity == 0 {
                    return CollectionItemView::from(entry).with_ducats(self.ducats_for(entry));
                }
                // Both lookups go through the market's own name for the item: the live cache is
                // keyed by what was asked for, and that is never the catalog's name for a relic.
                let market_name = self
                    .prices
                    .as_ref()
                    .and_then(|prices| prices.market_name(&entry.item.name));
                // A live check answers about the listing's default rank, which is rank 0: the
                // orders endpoint returns the cheapest sellers and those are unranked copies.
                // Measured 2026-07-30, `arcane_reaper` answers 10p unranked against 350p at rank 5.
                // The cache and the checked-price map are keyed by listing name alone, so both
                // numbers would otherwise land on every rank row of that name and quote a maxed
                // arcane at what an unranked one goes for.
                let unranked = entry.rank.unwrap_or(0) == 0;
                let live = market_name
                    .as_deref()
                    .filter(|_| unranked)
                    .zip(self.live.as_ref())
                    .and_then(|(name, cache)| cache.get(name));
                let stored =
                    market_name
                        .as_deref()
                        .zip(self.prices.as_ref())
                        .map(|(name, prices)| {
                            prices.ranked_price_for(name, entry.rank, entry.at_max_rank())
                        });
                // A price the player checked against warframe.market is persisted into the price
                // table so it outlives that cache's fifteen minutes: most relics have no dump price
                // at all, and everywhere else the checked number is the better of the two.
                // Presenting either as a dump price once the cache has dropped it would attribute
                // it to a file it did not come from.
                let checked = market_name
                    .as_deref()
                    .filter(|_| unranked)
                    .zip(self.prices.as_ref())
                    .is_some_and(|(name, prices)| prices.has_checked_price(name));
                // Resolving to a market name is the whole test for whether this item can be
                // priced at all, and it is a different fact from having a price: an unswept relic
                // resolves and shows a dash. The page control counts these, because counting
                // everything owned promised prices for items the backend drops before it makes a
                // single request.
                CollectionItemView::priced(
                    entry,
                    live.or(stored.and_then(|price| price.platinum)),
                    live.is_some() || checked,
                    market_name.is_some(),
                )
                // A live check answers for the listing, which is the unranked one, so it does not
                // settle a part-ranked copy. The bound stands until the copy is finished.
                .with_price_ceiling(stored.and_then(|price| price.ceiling))
                // Read from the same table whether or not this copy has a price, and never from the
                // live cache: the orders endpoint reports who is selling, not who bought.
                .with_monthly_trades(
                    market_name
                        .as_deref()
                        .zip(self.prices.as_ref())
                        .and_then(|(name, prices)| prices.monthly_trades(name)),
                )
                .with_ducats(self.ducats_for(entry))
            })
            .collect::<Vec<_>>();
        items.sort_by(|left, right| left.id.cmp(&right.id));
        let total_entries = items.len();
        let mut health = self.health.clone();
        health.database = BackendHealth::ready("SQLite database available", None)?;
        Ok(AppView {
            collection: CollectionView {
                items,
                total_entries,
                snapshot,
                pricing: self.pricing,
            },
            mastery,
            reward: self.reward.clone(),
            health,
            market_account: MarketAccountView {
                listable: if self.reads_inventory
                    && let Some(items) = &self.listing_items
                {
                    self.listable
                        .get_or_init(|| listable_rows(items, &collection))
                        .clone()
                } else {
                    Vec::new()
                },
                presence: self.presence,
                ..self.market_account.clone()
            },
        })
    }

    /// What is left to master, and how far along the account is, for the Mastery tab.
    ///
    /// The list is the catalogue's masterable equipment minus what the account has mastered:
    /// rows the store holds unmastered at any quantity (an item sold before it was ranked is
    /// still to do) and the catalogue's items the store has never seen. Mastered rows are
    /// progress whether or not they are still held, which is how the game's profile counts.
    /// Totals are the catalogue's masterable set per category, so a held row the catalogue
    /// cannot resolve is neither listed nor counted: the checklist is the catalogue's word,
    /// and the collection still shows the row.
    ///
    /// Only once an inventory has actually been read: before that "never mastered" would mean
    /// "unknown". And only under a mode that reads the inventory: Companion and Overlay present
    /// a saved snapshot, and a snapshot does not get to say what the account never held. Built
    /// at view time rather than stored, so a catalogue that reloads under the snapshot moves
    /// the list without rewriting the record of the account.
    fn mastery_checklist(
        &self,
        collection: &Collection,
        inventory_read: bool,
    ) -> Result<MasteryChecklistView, AppError> {
        const CATEGORIES: [Category; 4] = [
            Category::Frame,
            Category::Weapon,
            Category::Companion,
            Category::Vehicle,
        ];
        let Some(catalog) = self.mastery_catalog.as_deref() else {
            return Ok(MasteryChecklistView::unavailable());
        };
        if !(self.reads_inventory && inventory_read) {
            return Ok(MasteryChecklistView::unavailable());
        }
        let slot = |category: Category| CATEGORIES.iter().position(|known| *known == category);
        // (mastered, total) per category, in CATEGORIES order.
        let mut counts = [(0usize, 0usize); CATEGORIES.len()];
        let mut held = Vec::new();
        let mut items = Vec::new();
        for entry in collection.entries() {
            let path = entry.item.id.catalog_path();
            // Masterable implies an equipment category at parse time, so a `None` here is a row
            // the catalogue does not call masterable, not a gap to paper over.
            let Some(index) = catalog
                .resolve(path)
                .and_then(|metadata| metadata.category().filter(|_| metadata.masterable()))
                .and_then(slot)
            else {
                continue;
            };
            held.push(path);
            counts[index].1 += 1;
            if entry.mastered {
                counts[index].0 += 1;
            } else {
                items.push(CollectionItemView::from(entry));
            }
        }
        for entry in catalog.unowned_masterables(held.iter().copied())? {
            let index = slot(entry.item.category)
                .expect("unowned_masterables yields equipment categories only");
            counts[index].1 += 1;
            items.push(CollectionItemView::from(&entry));
        }
        items.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(MasteryChecklistView {
            available: true,
            items,
            totals: CATEGORIES
                .iter()
                .zip(counts)
                .map(|(category, (mastered, total))| MasteryCategoryTotal {
                    category: *category,
                    mastered,
                    total,
                })
                .collect(),
        })
    }

    /// The catalogue's ducats for this entry, joined by path: the same route enrichment takes,
    /// so the " Blueprint" suffix that separates the two vocabularies never applies.
    fn ducats_for(&self, entry: &warframe_domain::InventoryEntry) -> Option<u32> {
        self.ducats
            .as_ref()
            .and_then(|table| table.get(entry.item.id.catalog_path()))
    }

    pub fn enrich_collection_from_catalog(
        &mut self,
        catalog: &CatalogIndex,
    ) -> Result<AppView, AppError> {
        let collection = self.store.load_collection()?;
        let entries = collection
            .entries()
            .map(|entry| {
                // By path, not by id: a ranked row's id carries its rank, and the catalogue has
                // never heard of it. Resolving on the raw id left every ranked mod holding the
                // decoder's fallback label and no artwork.
                let Some(metadata) = catalog.resolve(entry.item.id.catalog_path()) else {
                    return Ok(entry.clone());
                };
                let mut item = CatalogItem::new(
                    entry.item.id.clone(),
                    metadata.name(),
                    metadata.category().unwrap_or(entry.item.category),
                )?;
                if let Some(image_name) = metadata.image_name() {
                    item = item.with_image_name(image_name)?;
                }
                let enriched = InventoryEntry::new(item, entry.quantity)
                    .with_mastered(entry.mastered)
                    .with_equipped(entry.equipped);
                // Enrichment is about the card, not the copies. Dropping the rank here put both
                // rows of a mod back on one price.
                Ok(match entry.rank {
                    Some(rank) => enriched.with_rank(rank, entry.max_rank),
                    None => enriched,
                })
            })
            .collect::<Result<Vec<_>, DomainError>>()?;
        self.store
            .update_collection_metadata(&InventorySnapshot::coherent(entries)?)?;
        self.current_view()
    }

    pub fn apply_inventory_snapshot(
        &mut self,
        snapshot: InventorySnapshot,
        meta: SnapshotMeta,
    ) -> Result<AppView, AppError> {
        self.replace_collection(&snapshot, &meta)?;
        self.reward = RewardAdvisor::advise(Vec::new());
        self.health.game_reader = BackendHealth::inventory_sync(&meta)?;
        if !meta.is_fake() {
            self.health.reset_phase_one_integrations()?;
        }
        self.current_view()
    }

    pub fn apply_reward_candidates(
        &mut self,
        rewards: Vec<RewardCandidate>,
    ) -> Result<AppView, AppError> {
        self.reward = RewardAdvisor::advise(rewards);
        self.current_view()
    }

    pub fn load_fake_session(&mut self) -> Result<AppView, AppError> {
        let session = fake_session::build()?;
        self.apply_inventory_snapshot(session.snapshot, session.meta)?;
        self.health.capture = BackendHealth::degraded("Fake session; capture not connected")?;
        self.health.catalog = BackendHealth::degraded("Fake session; live catalog not connected")?;
        self.health.market = BackendHealth::degraded("Fake session; live market not connected")?;
        self.apply_reward_candidates(session.rewards)
    }

    pub fn finish_inventory_refresh(
        &mut self,
        attempt: Result<(AcquisitionResult, SnapshotMeta), AcquisitionFailure>,
        catalog: Option<(CatalogLoadSource, u64)>,
    ) -> Result<AppView, AppError> {
        match attempt {
            Ok((result, meta)) => {
                self.replace_collection(result.snapshot(), &meta)?;
                // The inventory did not change when the request failed, so a failed refresh
                // leaves the previous facts untouched.
                self.mastery_facts = Some(result.mastery_facts().clone());
                self.reward = RewardAdvisor::advise(Vec::new());
                self.health.game_reader = BackendHealth::inventory_sync(&meta)?;
                self.health.acquisition_stages = result
                    .health()
                    .stages()
                    .iter()
                    .copied()
                    .map(AcquisitionStageView::from)
                    .collect();
                self.health.catalog = match catalog {
                    // `FreshCache` cannot arrive here: the item catalog's `load` has no age
                    // check and reports only `Network` or `StaleCache`. It shares the ready row
                    // because a young cached generation would be current if it ever did.
                    Some((CatalogLoadSource::Network | CatalogLoadSource::FreshCache, fetched)) => {
                        BackendHealth::ready(
                            "Current WFCD catalog loaded",
                            Some(fetched.to_string()),
                        )?
                    }
                    Some((CatalogLoadSource::StaleCache, fetched)) => BackendHealth::new(
                        HealthState::Degraded,
                        "Using cached WFCD catalog",
                        Some(fetched.to_string()),
                    )?,
                    None => {
                        let last_success = self.health.catalog.last_success.clone();
                        BackendHealth::new(
                            HealthState::Degraded,
                            "Catalog status unavailable",
                            last_success,
                        )?
                    }
                };
            }
            Err(failure) => {
                let last_success = self.health.game_reader.last_success.clone();
                self.health.acquisition_stages = failure
                    .health()
                    .stages()
                    .iter()
                    .copied()
                    .map(AcquisitionStageView::from)
                    .collect();
                self.health.game_reader = match failure.error() {
                    AcquisitionError::GameNotRunning | AcquisitionError::LauncherRunning => {
                        BackendHealth::idle(failure.to_string(), last_success)?
                    }
                    _ => match failure.health().stages().first().map(|stage| stage.state()) {
                        Some(StageState::Degraded) => BackendHealth::new(
                            HealthState::Degraded,
                            failure.to_string(),
                            last_success,
                        )?,
                        _ => BackendHealth::new(
                            HealthState::Failed,
                            failure.to_string(),
                            last_success,
                        )?,
                    },
                };
            }
        }
        self.current_view()
    }

    pub fn refresh_from(&mut self, port: &dyn AcquisitionPort) -> Result<AppView, AppError> {
        match port.refresh() {
            InventoryRefreshOutcome::Success {
                result,
                meta,
                catalog_source,
                catalog_fetched_unix,
            } => self.finish_inventory_refresh(
                Ok((result, meta)),
                Some((catalog_source, catalog_fetched_unix)),
            ),
            InventoryRefreshOutcome::AcquisitionFailed(failure) => {
                self.finish_inventory_refresh(Err(failure), None)
            }
            InventoryRefreshOutcome::CatalogFailed => {
                self.record_catalog_failure("No valid WFCD catalog is available")
            }
        }
    }

    pub fn record_catalog_failure(
        &mut self,
        message: impl Into<String>,
    ) -> Result<AppView, AppError> {
        let message = message.into();
        log::warn!("health: catalog failed: {message}");
        self.health.catalog = BackendHealth::failed(message)?;
        self.current_view()
    }

    pub fn record_log_monitor_failure(
        &mut self,
        message: impl Into<String>,
    ) -> Result<AppView, AppError> {
        let message = message.into();
        // The monitor thread re-records this every poll; log only the transition into the state.
        if self.health.log_monitor.state() != HealthState::Failed {
            log::warn!("health: log monitor failed: {message}");
        }
        self.health.log_monitor = BackendHealth::failed(message)?;
        self.current_view()
    }

    pub fn record_log_monitor_degraded(
        &mut self,
        message: impl Into<String>,
    ) -> Result<AppView, AppError> {
        let message = message.into();
        if self.health.log_monitor.state() != HealthState::Degraded {
            log::warn!("health: log monitor degraded: {message}");
        }
        let last_success = self.health.log_monitor.last_success.clone();
        self.health.log_monitor = BackendHealth::new(HealthState::Degraded, message, last_success)?;
        self.current_view()
    }

    pub fn record_log_monitor_idle(
        &mut self,
        message: impl Into<String>,
    ) -> Result<AppView, AppError> {
        let message = message.into();
        if self.health.log_monitor.state() != HealthState::Idle {
            log::info!("health: log monitor idle: {message}");
        }
        let last_success = self.health.log_monitor.last_success.clone();
        self.health.log_monitor = BackendHealth::idle(message, last_success)?;
        self.current_view()
    }

    pub fn record_log_monitor_ready(&mut self) -> Result<AppView, AppError> {
        if self.health.log_monitor.state() != HealthState::Ready {
            log::info!("health: log monitor ready");
        }
        let last_success = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .to_string();
        self.health.log_monitor = BackendHealth::ready("EE.log monitor ready", Some(last_success))?;
        self.current_view()
    }

    pub fn record_game_process_ready(&mut self) -> Result<AppView, AppError> {
        log::info!("health: game process ready");
        let last_success = self.health.game_reader.last_success.clone();
        self.health.game_reader = BackendHealth::new(
            HealthState::Ready,
            "Warframe process connected",
            last_success,
        )?;
        // `acquisition_stages` only changes on a full acquisition attempt, not on every monitor
        // tick, so a transient "game not found" blip during startup (briefly classified as
        // GameDiscovery/Degraded, e.g. GameNotRunning or LauncherRunning) would otherwise sit
        // there forever once the process reconnects, since nothing else clears it. An unrelated
        // failure (say, AuthorizationNotFound while logged out) is real information and must
        // survive the process merely being seen again.
        if self
            .health
            .acquisition_stages
            .iter()
            .all(|stage| stage.stage == "game_discovery" && stage.state != HealthState::Ready)
        {
            self.health.acquisition_stages.clear();
        }
        self.current_view()
    }

    pub fn record_capture_ready(
        &mut self,
        observed_at: impl Into<String>,
    ) -> Result<AppView, AppError> {
        let observed_at = observed_at.into();
        log::info!("health: capture ready at {observed_at}");
        self.health.capture =
            BackendHealth::ready("Reward screen observer ready", Some(observed_at))?;
        self.current_view()
    }

    pub fn record_capture_source_ready(
        &mut self,
        source: &str,
        elapsed_ms: u128,
        observed_at: impl Into<String>,
    ) -> Result<AppView, AppError> {
        let observed_at = observed_at.into();
        let source = if source.eq_ignore_ascii_case("memory") {
            "Memory"
        } else {
            "OCR"
        };
        log::info!("health: capture ready at {source} ({elapsed_ms} ms) by {observed_at}");
        self.health.capture = BackendHealth::ready(
            format!("{source} reward observer ready ({elapsed_ms} ms)"),
            Some(observed_at),
        )?;
        self.current_view()
    }

    /// Live prices arrived for at least one card. Until this fires the overlay shows an em dash
    /// rather than a zero, so the panel never implies an item is worthless when it is just unpriced.
    pub fn record_market_ready(
        &mut self,
        priced: usize,
        observed_at: impl Into<String>,
    ) -> Result<AppView, AppError> {
        let observed_at = observed_at.into();
        log::info!("health: market ready, {priced} priced, at {observed_at}");
        self.health.market = BackendHealth::ready(
            format!("warframe.market pricing ready ({priced} priced)"),
            Some(observed_at),
        )?;
        self.current_view()
    }

    pub fn record_market_degraded(
        &mut self,
        message: impl Into<String>,
    ) -> Result<AppView, AppError> {
        let message = message.into();
        log::warn!("health: market degraded: {message}");
        let last_success = self.health.market.last_success.clone();
        self.health.market = BackendHealth::new(HealthState::Degraded, message, last_success)?;
        self.current_view()
    }

    /// The daily dump loaded, and the collection is priced from it.
    ///
    /// Kept apart from `record_market_ready` because the two say different things: that one
    /// reports whether the overlay reached warframe.market seconds ago, this one reports which
    /// day's dump the collection's numbers are from. Written to one row, whichever ran last
    /// erased the other, and a reader looking for the dump's date found a unix timestamp.
    pub fn record_collection_prices_ready(
        &mut self,
        priced: usize,
        dump_date: impl Into<String>,
    ) -> Result<AppView, AppError> {
        let dump_date = dump_date.into();
        log::info!("health: collection prices ready, {dump_date}, {priced} items");
        self.health.collection_prices = BackendHealth::ready(
            format!("Priced from the {dump_date} price dump ({priced} items)"),
            Some(dump_date),
        )?;
        self.current_view()
    }

    pub fn record_collection_prices_degraded(
        &mut self,
        message: impl Into<String>,
    ) -> Result<AppView, AppError> {
        let message = message.into();
        log::warn!("health: collection prices degraded: {message}");
        let last_success = self.health.collection_prices.last_success.clone();
        self.health.collection_prices =
            BackendHealth::new(HealthState::Degraded, message, last_success)?;
        self.current_view()
    }

    pub fn record_capture_degraded(
        &mut self,
        message: impl Into<String>,
    ) -> Result<AppView, AppError> {
        let message = message.into();
        log::warn!("health: capture degraded: {message}");
        let last_success = self.health.capture.last_success.clone();
        self.health.capture = BackendHealth::new(HealthState::Degraded, message, last_success)?;
        self.current_view()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AppView {
    collection: CollectionView,
    mastery: MasteryChecklistView,
    reward: RewardView,
    health: HealthView,
    market_account: MarketAccountView,
}

impl AppView {
    pub fn collection(&self) -> &CollectionView {
        &self.collection
    }

    pub fn mastery(&self) -> &MasteryChecklistView {
        &self.mastery
    }

    pub fn reward(&self) -> &RewardView {
        &self.reward
    }

    pub fn health(&self) -> &HealthView {
        &self.health
    }

    pub fn market_account(&self) -> &MarketAccountView {
        &self.market_account
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct CollectionView {
    items: Vec<CollectionItemView>,
    total_entries: usize,
    snapshot: Option<SnapshotMeta>,
    /// A live pricing pass in flight: the player asked about the page in front of them.
    pricing: Option<PricingProgress>,
}

/// What is left to master, and how far along the account is. `available` is false until an
/// inventory has been read under a mode that reads it and the catalogue has loaded; the page
/// says so instead of showing an empty list that would mean "unknown".
#[derive(Clone, Debug, Serialize)]
pub struct MasteryChecklistView {
    available: bool,
    items: Vec<CollectionItemView>,
    totals: Vec<MasteryCategoryTotal>,
}

impl MasteryChecklistView {
    fn unavailable() -> Self {
        Self {
            available: false,
            items: Vec::new(),
            totals: Vec::new(),
        }
    }

    pub fn available(&self) -> bool {
        self.available
    }

    pub fn items(&self) -> &[CollectionItemView] {
        &self.items
    }

    pub fn totals(&self) -> &[MasteryCategoryTotal] {
        &self.totals
    }
}

/// Mastered and total for one equipment category, counted the way the game's profile counts:
/// an item mastered and since sold is still mastered.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MasteryCategoryTotal {
    pub category: Category,
    pub mastered: usize,
    pub total: usize,
}

/// How far a live pricing pass has got. One statement for the whole page, whoever asked for it:
/// the requests come out of one shared budget, so two counters would describe one queue twice.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct PricingProgress {
    pub done: usize,
    pub total: usize,
}

impl CollectionView {
    pub fn items(&self) -> &[CollectionItemView] {
        &self.items
    }

    pub fn total_entries(&self) -> usize {
        self.total_entries
    }

    pub fn snapshot(&self) -> Option<&SnapshotMeta> {
        self.snapshot.as_ref()
    }

    pub fn pricing(&self) -> Option<PricingProgress> {
        self.pricing
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct CollectionItemView {
    id: String,
    name: String,
    category: Category,
    quantity: u32,
    mastered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    platinum: Option<u32>,
    /// The maxed quote for a copy stopped part-way up. Present only with `platinum`, and only when
    /// the market prices the two ends of the range but nothing between them.
    #[serde(skip_serializing_if = "Option::is_none")]
    platinum_ceiling: Option<u32>,
    /// Baro Ki'Teer's price for this item, from the catalogue rather than the market. Absent for
    /// anything that holds no ducats and while the catalogue has not loaded; present at quantity 0,
    /// because it describes the item rather than a sale.
    #[serde(skip_serializing_if = "Option::is_none")]
    ducats: Option<u32>,
    /// The rank these copies carry, absent for the unranked stack and for anything that cannot be
    /// ranked at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    rank: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_rank: Option<u32>,
    /// Copies installed in a build, absent when the inventory read did not establish it.
    #[serde(skip_serializing_if = "Option::is_none")]
    equipped: Option<u32>,
    live: bool,
    /// Whether warframe.market can be asked about this item at all.
    priceable: bool,
    /// How many of these the market completes in a month. Absent when nobody traded one today,
    /// which for a holding means the same as none.
    #[serde(skip_serializing_if = "Option::is_none")]
    monthly_trades: Option<u32>,
}

impl CollectionItemView {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn category(&self) -> Category {
        self.category
    }

    pub fn quantity(&self) -> u32 {
        self.quantity
    }

    pub fn mastered(&self) -> bool {
        self.mastered
    }

    pub fn image_url(&self) -> Option<&str> {
        self.image_url.as_deref()
    }

    pub fn platinum(&self) -> Option<u32> {
        self.platinum
    }

    /// The top of the range for a part-ranked copy the market brackets but never quotes.
    pub fn platinum_ceiling(&self) -> Option<u32> {
        self.platinum_ceiling
    }

    /// Baro's price for this item, where the catalogue publishes one.
    pub fn ducats(&self) -> Option<u32> {
        self.ducats
    }

    pub fn rank(&self) -> Option<u32> {
        self.rank
    }

    pub fn max_rank(&self) -> Option<u32> {
        self.max_rank
    }

    pub fn equipped(&self) -> Option<u32> {
        self.equipped
    }

    /// Whether this price came from warframe.market just now, rather than from the daily dump.
    pub fn live(&self) -> bool {
        self.live
    }

    /// Whether warframe.market has a listing this item's name resolves to. Not the same as having
    /// a price: a relic no dump in the last month has traded is priceable and shows a dash.
    pub fn priceable(&self) -> bool {
        self.priceable
    }

    /// The market's appetite for these, over a month. The other half of what a stack is worth: a
    /// correct 2p unit price on 182 copies is still not 364p if the game trades two a month.
    pub fn monthly_trades(&self) -> Option<u32> {
        self.monthly_trades
    }

    fn priced(
        entry: &warframe_domain::InventoryEntry,
        platinum: Option<u32>,
        live: bool,
        priceable: bool,
    ) -> Self {
        Self {
            platinum,
            live,
            priceable,
            ..Self::from(entry)
        }
    }

    fn with_price_ceiling(mut self, ceiling: Option<u32>) -> Self {
        self.platinum_ceiling = ceiling;
        self
    }

    fn with_monthly_trades(mut self, traded: Option<u32>) -> Self {
        self.monthly_trades = traded;
        self
    }

    fn with_ducats(mut self, ducats: Option<u32>) -> Self {
        self.ducats = ducats;
        self
    }
}

impl From<&warframe_domain::InventoryEntry> for CollectionItemView {
    fn from(entry: &warframe_domain::InventoryEntry) -> Self {
        Self {
            id: entry.item.id.as_str().to_owned(),
            name: entry.item.name.clone(),
            category: entry.item.category,
            quantity: entry.quantity,
            mastered: entry.mastered,
            image_url: entry.item.image_name.as_ref().map(|name| {
                format!(
                    "https://raw.githubusercontent.com/WFCD/warframe-items/master/data/img/{name}"
                )
            }),
            platinum: None,
            platinum_ceiling: None,
            ducats: None,
            rank: entry.rank,
            max_rank: entry.max_rank,
            equipped: entry.equipped,
            live: false,
            priceable: false,
            monthly_trades: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Ready,
    /// Enabled, unimpaired, and with nothing to do yet.
    ///
    /// Distinct from `Ready` on purpose. The reward observer spawns `xwininfo` and `tesseract`,
    /// and it starts spawning them once a relic baseline reaches the log, which arrives minutes
    /// before any reward screen does. So there is a real window in which the observer is working
    /// and has produced nothing yet, and calling that green would be a guess.
    /// Distinct from `Degraded` because nothing is wrong: reporting "waiting for work" as
    /// a fault trains the reader to ignore the colour that means a real fault.
    Idle,
    Degraded,
    Failed,
}

#[derive(Clone, Debug, Serialize)]
pub struct BackendHealth {
    state: HealthState,
    message: String,
    last_success: Option<String>,
}

impl BackendHealth {
    pub fn new(
        state: HealthState,
        message: impl Into<String>,
        last_success: Option<String>,
    ) -> Result<Self, AppError> {
        let message = message.into();
        if message.trim().is_empty() {
            return Err(AppError::BlankHealthMessage);
        }
        Ok(Self {
            state,
            message,
            last_success,
        })
    }

    pub fn ready(
        message: impl Into<String>,
        last_success: Option<String>,
    ) -> Result<Self, AppError> {
        Self::new(HealthState::Ready, message, last_success)
    }

    pub fn idle(
        message: impl Into<String>,
        last_success: Option<String>,
    ) -> Result<Self, AppError> {
        Self::new(HealthState::Idle, message, last_success)
    }

    pub fn degraded(message: impl Into<String>) -> Result<Self, AppError> {
        Self::new(HealthState::Degraded, message, None)
    }

    pub fn failed(message: impl Into<String>) -> Result<Self, AppError> {
        Self::new(HealthState::Failed, message, None)
    }

    fn inventory_sync(meta: &SnapshotMeta) -> Result<Self, AppError> {
        let message = if meta.is_fake() {
            "Deterministic fake inventory loaded".to_owned()
        } else {
            format!("Inventory synchronized from {}", meta.source())
        };
        Self::ready(message, Some(meta.observed_at().unix_seconds().to_string()))
    }

    pub fn state(&self) -> HealthState {
        self.state
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn last_success(&self) -> Option<&str> {
        self.last_success.as_deref()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct HealthView {
    game_reader: BackendHealth,
    log_monitor: BackendHealth,
    capture: BackendHealth,
    catalog: BackendHealth,
    market: BackendHealth,
    /// The daily dump behind the collection's valuation. Its own row because it answers a
    /// different question from `market`: that one says whether the overlay could reach
    /// warframe.market just now, this one says how old the prices the collection is showing are.
    /// Sharing one row meant whichever wrote last erased the other's answer.
    collection_prices: BackendHealth,
    database: BackendHealth,
    acquisition_stages: Vec<AcquisitionStageView>,
    /// The linked warframe.market account, kept apart from `market`: that row answers "could we
    /// reach warframe.market for a price", and this one answers "is an account connected". One
    /// can be healthy while the other is not.
    market_account: BackendHealth,
}

impl HealthView {
    fn phase_one() -> Result<Self, AppError> {
        Ok(Self {
            game_reader: BackendHealth::idle("Warframe is not running", None)?,
            log_monitor: BackendHealth::idle("Waiting for Warframe", None)?,
            capture: BackendHealth::idle("OCR reward observer idle; no reward screen yet", None)?,
            catalog: BackendHealth::idle("Item catalog has not loaded yet", None)?,
            market: BackendHealth::idle(
                "warframe.market pricing idle; nothing to price yet",
                None,
            )?,
            collection_prices: BackendHealth::idle(
                "Collection price dump has not loaded yet",
                None,
            )?,
            database: BackendHealth::ready("SQLite database available", None)?,
            acquisition_stages: Vec::new(),
            market_account: BackendHealth::idle("No warframe.market account linked", None)?,
        })
    }

    fn reset_phase_one_integrations(&mut self) -> Result<(), AppError> {
        self.capture = BackendHealth::idle(
            "OCR reward observer idle; no reward screen yet",
            self.capture.last_success.clone(),
        )?;
        self.catalog = BackendHealth::idle("Item catalog has not loaded yet", None)?;
        self.market = BackendHealth::idle(
            "warframe.market pricing idle; nothing to price yet",
            self.market.last_success.clone(),
        )?;
        Ok(())
    }

    pub fn game_reader(&self) -> &BackendHealth {
        &self.game_reader
    }

    pub fn log_monitor(&self) -> &BackendHealth {
        &self.log_monitor
    }

    pub fn capture(&self) -> &BackendHealth {
        &self.capture
    }

    pub fn catalog(&self) -> &BackendHealth {
        &self.catalog
    }

    pub fn market(&self) -> &BackendHealth {
        &self.market
    }

    pub fn collection_prices(&self) -> &BackendHealth {
        &self.collection_prices
    }

    pub fn database(&self) -> &BackendHealth {
        &self.database
    }

    pub fn acquisition_stages(&self) -> &[AcquisitionStageView] {
        &self.acquisition_stages
    }

    pub fn market_account(&self) -> &BackendHealth {
        &self.market_account
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AcquisitionStageView {
    stage: &'static str,
    state: HealthState,
    message: String,
}

impl AcquisitionStageView {
    pub fn state(&self) -> HealthState {
        self.state
    }
}

impl From<warframe_acquisition::StageHealth> for AcquisitionStageView {
    fn from(value: warframe_acquisition::StageHealth) -> Self {
        let stage = match value.stage() {
            AcquisitionStage::GameDiscovery => "game_discovery",
            AcquisitionStage::MemoryPermission => "memory_permission",
            AcquisitionStage::AuthorizationDiscovery => "authorization_discovery",
            AcquisitionStage::EndpointFetch => "endpoint_fetch",
            AcquisitionStage::SchemaValidation => "schema_validation",
        };
        let state = match value.state() {
            StageState::Ready => HealthState::Ready,
            StageState::Idle => HealthState::Idle,
            StageState::Degraded => HealthState::Degraded,
            StageState::Failed => HealthState::Failed,
        };
        Self {
            stage,
            state,
            message: value.diagnostic().to_string(),
        }
    }
}

/// What the collection says about one order.
///
/// Four states rather than a boolean because "we disagree" and "we cannot say" are different
/// claims with different consequences, and collapsing them is how a stale snapshot turns into a
/// screen of confident accusations.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum OrderStatus {
    Ok,
    /// The collection holds none of this. The order outlived its item.
    Missing,
    /// The order lists more than the collection holds.
    Overshoot {
        owned: u32,
    },
    /// The comparison cannot be made, so no claim is offered and no fix is put on the row.
    Unverifiable,
}

/// One order with the collection's opinion of it.
#[derive(Clone, Debug, Serialize)]
pub struct ReconciledOrder {
    pub order: MarketOrder,
    /// warframe.market's English name for the item, for the row. Absent only if the item table is
    /// missing the entry entirely.
    pub name: Option<String>,
    /// The collection row this order's item resolves to, rank suffix or relic tier included, or
    /// `None` for an order that names no one row: a set, a sculpture, a retired item, a
    /// part-ranked copy. The interface's only way to say which holding a live listing belongs to:
    /// the order's `item_id` and the row's key are namespaces that share nothing, and only the
    /// item table joins them.
    pub row_id: Option<String>,
    pub status: OrderStatus,
}

/// Judge each order against the collection.
///
/// The rule: **a mismatch is claimed only when the snapshot is coherent and newer than the
/// order.** Everything else is `Unverifiable`, which carries no flag and no fix.
///
/// That restraint is not caution for its own sake. The application's stated failure posture is to
/// keep the last coherent inventory when the reader breaks, so a snapshot can be stale or absent
/// while looking exactly like a current one from here. Judging against one produces confident
/// accusations about orders that were never wrong: each with a delete button beside it.
pub fn reconcile_orders(
    orders: &[MarketOrder],
    items: &MarketItems,
    collection: &Collection,
    snapshot: Option<&SnapshotMeta>,
) -> Vec<ReconciledOrder> {
    // Quantity per card, summed across ranks. A card at two ranks is two entries in the
    // collection and one listing on the market, so comparing against either entry alone would
    // call a legitimate order an overshoot.
    let mut owned: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
    for entry in collection.entries() {
        *owned.entry(entry.item.id.catalog_path()).or_default() += entry.quantity;
    }

    orders
        .iter()
        .map(|order| ReconciledOrder {
            order: order.clone(),
            name: items.name(&order.item_id).map(str::to_owned),
            row_id: items.row_of(&order.item_id, order.rank, order.subtype.as_deref()),
            status: status_for(order, items, &owned, snapshot),
        })
        .collect()
}

fn status_for(
    order: &MarketOrder,
    items: &MarketItems,
    owned: &std::collections::HashMap<&str, u32>,
    snapshot: Option<&SnapshotMeta>,
) -> OrderStatus {
    // Owning none of something is the ordinary state for something you are trying to buy.
    if order.kind != OrderKind::Sell {
        return OrderStatus::Unverifiable;
    }
    // A rank names a particular copy, and the collection stores each rank separately. Which copies
    // the order means is not answerable from the order, so a maxed arcane listed at rank 5 is not
    // evidence about the unranked stack of the same card.
    if order.rank.is_some_and(|rank| rank > 0) {
        return OrderStatus::Unverifiable;
    }
    let (Some(snapshot), Some(updated_at)) = (snapshot, order.updated_at) else {
        return OrderStatus::Unverifiable;
    };
    // Both ingest adapters expose one ordered instant. Keeping format knowledge at those seams
    // makes this reconciliation module deeper and preserves locality for the money-adjacent rule.
    if snapshot.observed_at() <= updated_at {
        return OrderStatus::Unverifiable;
    }
    let Some(path) = items.catalog_path(&order.item_id) else {
        return OrderStatus::Unverifiable;
    };
    // The path exists but does not name one collection row: a relic's base projection stands for
    // four refinements the collection stores separately, and a set's path names the built item
    // rather than the parts a seller actually holds. Asking whether either is owned always answers
    // no, so an unguarded comparison would flag most of a real account's listings as missing and
    // offer to delete them.
    if !items.comparable(&order.item_id) {
        return OrderStatus::Unverifiable;
    }
    match owned.get(path).copied().unwrap_or(0) {
        0 => OrderStatus::Missing,
        held if held < order.quantity => OrderStatus::Overshoot { owned: held },
        _ => OrderStatus::Ok,
    }
}

/// Whether an account is linked, and whether it still works.
///
/// `NeedsRelink` is separate from `Unlinked` because they call for different things from the
/// player: one is an invitation, the other is a repair. Presenting a refused credential as an
/// unlinked account also loses the fact that something used to work, which is the part worth
/// reporting.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    #[default]
    Unlinked,
    Linked,
    NeedsRelink,
}

/// The account section's whole state.
#[derive(Clone, Debug, Default, Serialize)]
pub struct MarketAccountView {
    pub link: LinkState,
    /// Which credential store holds the token. Reported because a database file and a keyring are
    /// not equally strong, and the player is entitled to know which one they got.
    pub backing: Option<CredentialBacking>,
    pub orders: Vec<ReconciledOrder>,
    pub fetched_at: Option<String>,
    /// What the visible sell orders are asking, in total.
    pub listed_platinum: u32,
    /// How many orders carry a claim. Not a count of orders worth looking at: an unverifiable
    /// order is not a problem, and counting one would put a false alarm on the navigation of every
    /// machine that has not read the game yet.
    pub flagged: usize,
    /// The collection rows this account may publish a listing for.
    ///
    /// Row ids rather than paths, because the rows are what a listing names: an unranked stack and
    /// a maxed copy of one card are two listings (rank 0 and the ceiling) while a part-ranked
    /// copy between them is none, and a relic refinement is one of four. Sent rather than
    /// recomputed on the frontend because the rule is the resolver in the crate that parses
    /// warframe.market's own table. A second implementation in TypeScript would be a copy of a
    /// rule that exists to keep two vocabularies apart, and it would drift.
    pub listable: Vec<String>,
    /// What warframe.market shows this account as, and how it is being chosen.
    ///
    /// Not part of what `linked` computes: presence comes from a socket with its own lifetime, and
    /// an order fetch that reset it would blank the switch every refresh. `current_view` stamps it
    /// on instead, from the one place that holds it.
    pub presence: PresenceView,
}

/// The presence switch, as the screen needs it.
///
/// Two statuses rather than one, because they genuinely differ for the second or two a fresh
/// socket takes to be answered. Reporting only the committed one made the switch appear to ignore
/// the press: the reply to the click still said offline, and the choice did not appear to take
/// until the next poll seconds later.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct PresenceView {
    /// What the server last said it committed. `None` is offline: no socket, or one that has not
    /// been answered yet.
    pub status: Option<Presence>,
    /// What was last asked for. The switch marks this, so a press registers on the press, while
    /// `status` disagreeing is what the screen reports as not yet confirmed.
    pub wanted: Option<Presence>,
    /// Whether the status is being followed from the game reader rather than chosen by hand.
    pub auto: bool,
}

impl MarketAccountView {
    pub fn unlinked() -> Self {
        Self::default()
    }

    pub fn needs_relink() -> Self {
        Self {
            link: LinkState::NeedsRelink,
            ..Self::default()
        }
    }

    pub fn linked(
        backing: CredentialBacking,
        orders: Vec<ReconciledOrder>,
        fetched_at: String,
    ) -> Self {
        // A hidden order is offered to nobody and a buy order is money going out, so neither is
        // part of what this account is asking for.
        //
        // `platinum` prices one trade rather than one unit: a bulk listing of 300 relics at 18p
        // per six is asking 900p, not 5,400p. Measured against the live API, where roughly a third
        // of the orders on a traded relic carry `perTrade: 6`, so multiplying the two figures
        // straight together would overstate the headline number several times over.
        let listed_platinum = orders
            .iter()
            .filter(|entry| entry.order.visible && entry.order.kind == OrderKind::Sell)
            .map(|entry| {
                entry
                    .order
                    .platinum
                    .saturating_mul(entry.order.quantity / entry.order.per_trade.max(1))
            })
            .sum();
        let flagged = orders
            .iter()
            .filter(|entry| {
                matches!(
                    entry.status,
                    OrderStatus::Missing | OrderStatus::Overshoot { .. }
                )
            })
            .count();
        Self {
            link: LinkState::Linked,
            backing: Some(backing),
            orders,
            fetched_at: Some(fetched_at),
            listed_platinum,
            flagged,
            listable: Vec::new(),
            presence: PresenceView::default(),
        }
    }
}

/// Available collection rows with a market listing at their current rank or refinement.
pub fn listable_rows(items: &MarketItems, collection: &Collection) -> Vec<String> {
    collection
        .entries()
        .filter(|entry| entry.quantity > 0)
        .filter(|entry| {
            items
                .listing_for(entry.item.id.as_str(), entry.at_max_rank().unwrap_or(false))
                .is_some()
        })
        .map(|entry| entry.item.id.as_str().to_owned())
        .collect()
}

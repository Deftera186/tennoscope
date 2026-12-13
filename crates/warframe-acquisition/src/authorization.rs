use std::{
    cmp::{Ordering, Reverse},
    collections::VecDeque,
};

use memchr::memmem;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    AcquisitionError, GameProcess, InventoryAuthorization, MemoryReader, RegionScanPriority,
};

/// How far apart a login response's "id" and "Nonce" may sit. Build 2026.12.11 puts them 796 bytes
/// apart, nearly all of it the CDN, NRS and IRC server lists between them.
const LOGIN_SEARCH_DISTANCE: usize = 2048;
const CANDIDATE_OVERLAP: usize = LOGIN_SEARCH_DISTANCE + 128;
const MAX_CHUNK_SIZE: usize = 1024 * 1024;
const PREFERRED_SCAN_BYTES: usize = 152 * 1024 * 1024;
const FALLBACK_SCAN_BYTES: usize = 64 * 1024 * 1024;
const MAX_PREFERRED_REGION_BYTES: usize = 128 * 1024 * 1024;
const FALLBACK_SAMPLE_BYTES: usize = 4 * 1024 * 1024;
const CONFIDENT_URL_COPIES: usize = 3;
const MAX_DISTINCT_CANDIDATES_PER_RANK: usize = 8;
const MAX_LOCATIONS_PER_CANDIDATE: usize = 16;
const URL_ACCOUNT_MARKER: &[u8] = b"accountId=";
const URL_NONCE_MARKER: &[u8] = b"&nonce=";
const LOGIN_ID_MARKER: &[u8] = b"\"id\"";
const LOGIN_NONCE_MARKER: &[u8] = b"\"Nonce\"";

pub struct AuthorizationScanner {
    chunk_size: usize,
}

impl AuthorizationScanner {
    pub fn new(chunk_size: usize) -> Self {
        Self {
            chunk_size: chunk_size.clamp(1, MAX_CHUNK_SIZE),
        }
    }

    pub fn scan(
        &self,
        memory: &dyn MemoryReader,
        process: &GameProcess,
    ) -> Result<InventoryAuthorization, AcquisitionError> {
        self.scan_with_policy(memory, process, ScanPolicy::default())
    }

    fn scan_with_policy(
        &self,
        memory: &dyn MemoryReader,
        process: &GameProcess,
        policy: ScanPolicy,
    ) -> Result<InventoryAuthorization, AcquisitionError> {
        let mut regions = memory.readable_regions(process)?;
        regions.sort_by_key(|region| (Reverse(region.scan_priority()), region.start()));
        let region_count = regions.len();
        log::debug!(
            "authorization scan: regions={region_count} preferred_bytes={} fallback_bytes={}",
            policy.preferred_bytes,
            policy.fallback_bytes
        );
        let mut candidates = CandidateAccumulator::default();
        let mut read_buffer = Zeroizing::new(vec![0_u8; self.chunk_size]);
        let mut fallback = Vec::with_capacity(regions.len());
        let mut preferred_remaining = policy.preferred_bytes;
        let mut skipped_bytes = 0_u64;

        for region in regions {
            let preferred = region.scan_priority() == RegionScanPriority::WritableAnonymous
                && region.len() <= policy.max_preferred_region_bytes;
            if !preferred || preferred_remaining == 0 {
                fallback.push(ScanRange::whole(region));
                continue;
            }
            let scan_len = region.len().min(preferred_remaining);
            let (_, skipped) = scan_range(
                memory,
                process,
                ScanRange::new(region, 0, scan_len),
                &mut read_buffer,
                &mut candidates,
                self.chunk_size,
            )?;
            skipped_bytes += skipped;
            preferred_remaining -= scan_len;
            if scan_len < region.len() {
                let tail_start = scan_len.saturating_sub(CANDIDATE_OVERLAP);
                fallback.push(ScanRange::new(
                    region,
                    tail_start,
                    region.len() - tail_start,
                ));
            }
        }

        fallback.sort_by_key(|range| {
            (
                Reverse(range.region.scan_priority()),
                range.region.start(),
                range.offset,
            )
        });
        let mut fallback = fallback
            .into_iter()
            .map(FallbackCursor::new)
            .collect::<VecDeque<_>>();
        let (mut sampled, skipped) = self.drain_fallback(
            memory,
            process,
            &mut fallback,
            &mut read_buffer,
            &mut candidates,
            policy,
            policy.fallback_bytes,
        )?;
        skipped_bytes += skipped;

        // A budget is a guess about where the credential sits, and on a small-memory machine the
        // guess misses: the same session read fine once and then reported "not found" on the retry
        // because the sampler simply never looked at the page holding it. Nothing found at all is
        // not evidence of absence, so spend the rest of the address space rather than report a
        // conclusion we did not earn. A found-but-ambiguous result is a real answer and stops here.
        let budgeted = Coverage {
            complete: fallback.is_empty(),
            skipped_bytes,
        };
        let mut coverage = budgeted;
        candidates.collapse_stale_nonces();
        let exhaustive = candidates.is_empty();
        if exhaustive {
            let (extra, extra_skipped) = self.drain_fallback(
                memory,
                process,
                &mut fallback,
                &mut read_buffer,
                &mut candidates,
                policy,
                usize::MAX,
            )?;
            sampled += extra;
            skipped_bytes += extra_skipped;
            coverage = Coverage {
                complete: fallback.is_empty(),
                skipped_bytes,
            };
        } else if (distinct_pair_count(&candidates) == 1 || candidates.older_source().is_some())
            && !candidates.url.overflowed
            && !candidates.login.overflowed
            && (!budgeted.complete || budgeted.skipped_bytes != 0)
        {
            // Disjoint samples can straddle a copy so neither side parses whole; re-scan the
            // whole regions holding the lone pair, or the two that leave one once the older
            // source drops, before calling it unconfirmed.
            let mut locations = Vec::new();
            for set in [&candidates.url, &candidates.login] {
                for candidate in &set.candidates {
                    locations.extend_from_slice(&candidate.locations);
                }
            }
            let mut rescanned = Vec::new();
            for region in memory.readable_regions(process)? {
                let holds = locations.iter().any(|location| {
                    *location >= region.start()
                        && *location < region.start().saturating_add(region.len() as u64)
                });
                if holds && !rescanned.contains(&region) {
                    rescanned.push(region);
                    let (read, rescan_skipped) = scan_range(
                        memory,
                        process,
                        ScanRange::whole(region),
                        &mut read_buffer,
                        &mut candidates,
                        self.chunk_size,
                    )?;
                    sampled += read;
                    skipped_bytes += rescan_skipped;
                }
            }
            // The rescan can add a newer nonce for the same account, so collapse before deciding.
            candidates.collapse_stale_nonces();
            // Until the older source drops, its pair reads as a conflict here; dropping it before
            // the drain would let a second account the drain finds stand alone.
            if candidates.older_source().is_none()
                && let Some(decisive) = confident_or_agreed(&mut candidates)
            {
                trace_candidates(region_count, sampled, exhaustive, &candidates);
                return decisive;
            }
            let (extra, extra_skipped) = self.drain_fallback(
                memory,
                process,
                &mut fallback,
                &mut read_buffer,
                &mut candidates,
                policy,
                usize::MAX,
            )?;
            sampled += extra;
            skipped_bytes += extra_skipped;
            coverage = Coverage {
                complete: fallback.is_empty(),
                skipped_bytes,
            };
        }

        trace_candidates(region_count, sampled, exhaustive, &candidates);
        let (url_pairs, url_max_copies, url_overflowed, login_pairs, login_overflowed) =
            candidate_counts(&candidates);
        let nonce_fields = candidates.nonce_fields.len();
        let selected = select_with_coverage(candidates, coverage);
        if let Err(error) = &selected {
            log::warn!(
                "authorization scan: {error} url_pairs={url_pairs} url_max_copies={url_max_copies} url_overflowed={url_overflowed} login_pairs={login_pairs} login_overflowed={login_overflowed} nonce_fields={nonce_fields} coverage_complete={} skipped_bytes={}",
                coverage.complete,
                coverage.skipped_bytes
            );
        }
        selected
    }

    /// Sample fallback ranges round-robin until `budget` bytes are read or every cursor is spent.
    ///
    /// Returns the bytes actually read and the bytes skipped unreadable, both less than the
    /// budget once the cursors run dry.
    #[allow(clippy::too_many_arguments)]
    fn drain_fallback(
        &self,
        memory: &dyn MemoryReader,
        process: &GameProcess,
        fallback: &mut VecDeque<FallbackCursor>,
        read_buffer: &mut Zeroizing<Vec<u8>>,
        candidates: &mut CandidateAccumulator,
        policy: ScanPolicy,
        budget: usize,
    ) -> Result<(usize, u64), AcquisitionError> {
        let mut remaining = budget;
        let mut read_total = 0_usize;
        let mut skipped_total = 0_u64;
        while remaining > 0 {
            let Some(mut cursor) = fallback.pop_front() else {
                break;
            };
            let Some(sample_offset) = cursor.next_sample_offset(policy.fallback_sample_bytes)
            else {
                continue;
            };
            // Non-zero samples start overlap-early so no credential falls in a blind seam.
            let overlap_start = sample_offset.saturating_sub(CANDIDATE_OVERLAP);
            let prefix = sample_offset - overlap_start;
            let sample_len = policy
                .fallback_sample_bytes
                .saturating_add(prefix)
                .min(cursor.range.len - overlap_start)
                .min(remaining.saturating_add(prefix));
            let (read, skipped) = scan_range(
                memory,
                process,
                ScanRange::new(
                    cursor.range.region,
                    cursor.range.offset + overlap_start,
                    sample_len,
                ),
                read_buffer,
                candidates,
                self.chunk_size,
            )?;
            read_total += read;
            skipped_total += skipped;
            // The seam overlap rides along free so a budgeted tail sample still reaches the range end.
            remaining = remaining.saturating_sub(read.saturating_sub(prefix));
            fallback.push_back(cursor);
        }
        Ok((read_total, skipped_total))
    }
}

#[derive(Clone, Copy)]
struct ScanPolicy {
    preferred_bytes: usize,
    fallback_bytes: usize,
    max_preferred_region_bytes: usize,
    fallback_sample_bytes: usize,
}

impl Default for ScanPolicy {
    fn default() -> Self {
        Self {
            preferred_bytes: PREFERRED_SCAN_BYTES,
            fallback_bytes: FALLBACK_SCAN_BYTES,
            max_preferred_region_bytes: MAX_PREFERRED_REGION_BYTES,
            fallback_sample_bytes: FALLBACK_SAMPLE_BYTES,
        }
    }
}

#[derive(Clone, Copy)]
struct ScanRange {
    region: crate::ReadableRegion,
    offset: usize,
    len: usize,
}

impl ScanRange {
    fn new(region: crate::ReadableRegion, offset: usize, len: usize) -> Self {
        Self {
            region,
            offset,
            len,
        }
    }

    fn whole(region: crate::ReadableRegion) -> Self {
        Self::new(region, 0, region.len())
    }
}

struct FallbackCursor {
    range: ScanRange,
    round: usize,
    visited_offsets: Vec<usize>,
}

impl FallbackCursor {
    fn new(range: ScanRange) -> Self {
        Self {
            range,
            round: 0,
            visited_offsets: Vec::new(),
        }
    }

    fn next_sample_offset(&mut self, slice_bytes: usize) -> Option<usize> {
        if self.range.len == 0 || slice_bytes == 0 {
            return None;
        }
        let max_offset = self
            .range
            .len
            .saturating_sub(slice_bytes.min(self.range.len));
        let sequential_rounds = self.range.len.div_ceil(slice_bytes);
        while self.round < sequential_rounds.saturating_add(3) {
            let round = self.round;
            self.round += 1;
            let offset = match round {
                0 => 0,
                1 => max_offset / 2,
                2 => max_offset,
                _ => (round - 2).saturating_mul(slice_bytes).min(max_offset),
            };
            if !self.visited_offsets.contains(&offset) {
                self.visited_offsets.push(offset);
                return Some(offset);
            }
        }
        None
    }
}

fn scan_range(
    memory: &dyn MemoryReader,
    process: &GameProcess,
    range: ScanRange,
    read_buffer: &mut Zeroizing<Vec<u8>>,
    candidates: &mut CandidateAccumulator,
    chunk_size: usize,
) -> Result<(usize, u64), AcquisitionError> {
    let mut consumed = 0_usize;
    let mut skipped = 0_u64;
    let mut overlap = Zeroizing::new(Vec::with_capacity(CANDIDATE_OVERLAP));
    while consumed < range.len {
        let requested = chunk_size.min(range.len - consumed);
        let absolute_offset = range
            .offset
            .checked_add(consumed)
            .ok_or(AcquisitionError::MemoryReadFailed { pid: process.pid() })?;
        let address = range
            .region
            .start()
            .checked_add(absolute_offset as u64)
            .ok_or(AcquisitionError::MemoryReadFailed { pid: process.pid() })?;
        let read = memory.read_at(process, address, &mut read_buffer[..requested])?;
        if read == 0 {
            skipped += (range.len - consumed) as u64;
            break;
        }

        let mut window = Zeroizing::new(Vec::with_capacity(overlap.len() + read));
        window.extend_from_slice(&overlap);
        append_read_and_wipe(&mut window, read_buffer, read);
        let window_start = address
            .checked_sub(overlap.len() as u64)
            .ok_or(AcquisitionError::MemoryReadFailed { pid: process.pid() })?;
        collect_candidates_at(&window, window_start, candidates);

        let keep = CANDIDATE_OVERLAP.min(window.len());
        wipe_bytes(&mut overlap);
        overlap.clear();
        overlap.extend_from_slice(&window[window.len() - keep..]);
        consumed += read;
    }
    Ok((consumed, skipped))
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum CandidateRank {
    LoginResponse,
    UrlEncoded,
}

struct Candidate {
    rank: CandidateRank,
    authorization: InventoryAuthorization,
    location: u64,
}

#[derive(Default)]
pub(crate) struct CandidateAccumulator {
    login: CandidateSet,
    url: CandidateSet,
    /// Where a login response's `"Nonce"` field was seen, paired or not, up to
    /// `MAX_LOCATIONS_PER_CANDIDATE`. With no login pair, a non-zero count in a report means the
    /// game still holds its login response and the pairing missed it, as in issue #37; zero
    /// means the response is gone from memory.
    nonce_fields: Vec<u64>,
}

#[derive(Default)]
struct CandidateSet {
    candidates: Vec<CountedCandidate>,
    overflowed: bool,
}

struct CountedCandidate {
    authorization: InventoryAuthorization,
    locations: Vec<u64>,
    sightings: usize,
}

impl CandidateSet {
    /// Drop every candidate but the newest one per account.
    ///
    /// A mistyped password, a re-login, or a session the game refreshed leaves each nonce it ever
    /// held resident in the process until the game itself restarts, and the scan finds all of
    /// them, which read as "multiple authorizations" and stayed unrecoverable for the rest of
    /// the play session. The nonce is a monotonically increasing counter for a given account, so
    /// the largest one is the live session; the smaller ones are dead credentials that would be
    /// rejected by the endpoint anyway. Ambiguity across *different* accounts is left alone: that
    /// one has no right answer and should still refuse.
    fn collapse_stale_nonces(&mut self) {
        let mut newest: Vec<usize> = Vec::new();
        for index in 0..self.candidates.len() {
            match newest.iter_mut().find(|kept| {
                self.candidates[**kept].authorization.account_id()
                    == self.candidates[index].authorization.account_id()
            }) {
                Some(kept) => {
                    if nonce_value(&self.candidates[index]) > nonce_value(&self.candidates[*kept]) {
                        *kept = index;
                    }
                }
                None => newest.push(index),
            }
        }
        if newest.len() == self.candidates.len() {
            return;
        }
        newest.sort_unstable();
        let mut index = 0;
        self.candidates.retain(|_| {
            let keep = newest.binary_search(&index).is_ok();
            index += 1;
            keep
        });
        // Overflow records pairs the accumulator never kept, so it still refuses below.
    }
}

fn nonce_value(candidate: &CountedCandidate) -> u64 {
    candidate
        .authorization
        .nonce()
        .parse::<u64>()
        .unwrap_or_default()
}

impl CandidateAccumulator {
    fn record(&mut self, candidate: Candidate) {
        let set = match candidate.rank {
            CandidateRank::LoginResponse => &mut self.login,
            CandidateRank::UrlEncoded => &mut self.url,
        };
        if let Some(existing) = set.candidates.iter_mut().find(|existing| {
            existing.authorization.account_id() == candidate.authorization.account_id()
                && existing.authorization.nonce() == candidate.authorization.nonce()
        }) {
            if !existing.locations.contains(&candidate.location) {
                existing.sightings = existing.sightings.saturating_add(1);
                if existing.locations.len() < MAX_LOCATIONS_PER_CANDIDATE {
                    existing.locations.push(candidate.location);
                }
            }
        } else if set.candidates.len() < MAX_DISTINCT_CANDIDATES_PER_RANK {
            set.candidates.push(CountedCandidate {
                authorization: candidate.authorization,
                locations: vec![candidate.location],
                sightings: 1,
            });
        } else {
            set.overflowed = true;
        }
    }

    fn take_confident_url(&mut self) -> Option<InventoryAuthorization> {
        if self.url.overflowed {
            return None;
        }
        // Locations cap out, so the unbounded sightings elect instead of tying at the cap.
        let highest = self
            .url
            .candidates
            .iter()
            .map(|candidate| candidate.sightings)
            .max()?;
        if highest < CONFIDENT_URL_COPIES
            || self
                .url
                .candidates
                .iter()
                .filter(|candidate| candidate.sightings == highest)
                .count()
                != 1
        {
            return None;
        }
        let index = self
            .url
            .candidates
            .iter()
            .position(|candidate| candidate.sightings == highest)
            .expect("unique maximum exists");
        Some(self.url.candidates.swap_remove(index).authorization)
    }

    /// Drop every nonce but the newest per account within each source. What this keeps does not
    /// depend on what the scan has yet to find, so it is safe between stages.
    fn collapse_stale_nonces(&mut self) {
        self.url.collapse_stale_nonces();
        self.login.collapse_stale_nonces();
    }

    /// The source holding the older nonce when the URL and the login response each hold one
    /// pair, for the same account.
    ///
    /// A URL copy left by an earlier login can sit beside the current login response. As within
    /// one source, the larger nonce is the live session; refusing the pair as ambiguous instead
    /// would keep the game unreadable until it exits. With a second account anywhere, neither
    /// source counts as older: removing one account's older copy could hand the choice to the
    /// other.
    fn older_source(&self) -> Option<CandidateRank> {
        let ([url], [login]) = (&self.url.candidates[..], &self.login.candidates[..]) else {
            return None;
        };
        if url.authorization.account_id() != login.authorization.account_id() {
            return None;
        }
        match nonce_value(url).cmp(&nonce_value(login)) {
            Ordering::Less => Some(CandidateRank::UrlEncoded),
            Ordering::Greater => Some(CandidateRank::LoginResponse),
            Ordering::Equal => None,
        }
    }

    /// Drop the older source's pair. Call it only once the scan is over: a second account found
    /// afterwards would no longer meet the dropped copy, and would be chosen instead of refused.
    fn drop_older_source(&mut self) {
        match self.older_source() {
            Some(CandidateRank::UrlEncoded) => self.url.candidates.clear(),
            Some(CandidateRank::LoginResponse) => self.login.candidates.clear(),
            None => {}
        }
    }

    fn saw_nonce_field(&mut self, location: u64) {
        if self.nonce_fields.len() < MAX_LOCATIONS_PER_CANDIDATE
            && !self.nonce_fields.contains(&location)
        {
            self.nonce_fields.push(location);
        }
    }

    fn is_empty(&self) -> bool {
        self.login.candidates.is_empty()
            && self.url.candidates.is_empty()
            && !self.login.overflowed
            && !self.url.overflowed
    }

    #[cfg(test)]
    fn retained_candidate_count(&self) -> usize {
        self.login.candidates.len() + self.url.candidates.len()
    }
}

#[cfg(test)]
fn collect_candidates(bytes: &[u8], output: &mut CandidateAccumulator) {
    collect_candidates_at(bytes, 0, output);
}

fn collect_candidates_at(bytes: &[u8], base: u64, output: &mut CandidateAccumulator) {
    collect_url_candidates(bytes, base, output);
    collect_login_candidates(bytes, base, output);
}

fn collect_url_candidates(bytes: &[u8], base: u64, output: &mut CandidateAccumulator) {
    for marker_start in find_all(bytes, URL_ACCOUNT_MARKER) {
        let account_start = marker_start + URL_ACCOUNT_MARKER.len();
        let account_end = account_start + 24;
        let nonce_marker_end = account_end + URL_NONCE_MARKER.len();
        if nonce_marker_end > bytes.len()
            || !is_account_id(&bytes[account_start..account_end])
            || &bytes[account_end..nonce_marker_end] != URL_NONCE_MARKER
        {
            continue;
        }

        let Some(nonce_end) = numeric_value_end(bytes, nonce_marker_end) else {
            continue;
        };
        push_candidate(
            output,
            CandidateRank::UrlEncoded,
            &bytes[account_start..account_end],
            &bytes[nonce_marker_end..nonce_end],
            base.saturating_add(marker_start as u64),
        );
    }
}

/// Pair a login response's account `"id"` with its `"Nonce"`, in either order: builds before
/// 2026.12.11 wrote `"id"` first, and 2026.12.11 writes it 796 bytes after `"Nonce"`. A pair is
/// only taken when no brace separates the two fields, so an `"id"` nested in another object, or
/// one in a neighbouring object, never pairs.
fn collect_login_candidates(bytes: &[u8], base: u64, output: &mut CandidateAccumulator) {
    for marker_start in find_all(bytes, LOGIN_NONCE_MARKER) {
        output.saw_nonce_field(base.saturating_add(marker_start as u64));
    }
    for marker_start in find_all(bytes, LOGIN_ID_MARKER) {
        let Some((account, after_account)) =
            quoted_json_value(bytes, marker_start + LOGIN_ID_MARKER.len())
        else {
            continue;
        };
        if !is_account_id(account) {
            continue;
        }
        let location = base.saturating_add(marker_start as u64);
        if let Some(nonce) = nonce_after(bytes, after_account) {
            push_candidate(
                output,
                CandidateRank::LoginResponse,
                account,
                nonce,
                location,
            );
        }
        if let Some(nonce) = nonce_before(bytes, marker_start) {
            push_candidate(
                output,
                CandidateRank::LoginResponse,
                account,
                nonce,
                location,
            );
        }
    }
}

/// The first `"Nonce"` value within reach after `from` that belongs to the same object; one in
/// a nested object is passed over.
fn nonce_after(bytes: &[u8], from: usize) -> Option<&[u8]> {
    let search_end = from.saturating_add(LOGIN_SEARCH_DISTANCE).min(bytes.len());
    find_all(&bytes[from..search_end], LOGIN_NONCE_MARKER).find_map(|relative| {
        let marker = from + relative;
        let (start, end) = nonce_span(bytes, marker)?;
        same_json_level(bytes, from, marker).then_some(&bytes[start..end])
    })
}

/// The last `"Nonce"` value within reach before `to` that belongs to the same object; one in a
/// nested object is passed over.
fn nonce_before(bytes: &[u8], to: usize) -> Option<&[u8]> {
    let search_start = to.saturating_sub(LOGIN_SEARCH_DISTANCE);
    find_all(&bytes[search_start..to], LOGIN_NONCE_MARKER)
        .filter_map(|relative| {
            let (start, end) = nonce_span(bytes, search_start + relative)?;
            same_json_level(bytes, end, to).then_some(&bytes[start..end])
        })
        .last()
}

fn nonce_span(bytes: &[u8], marker: usize) -> Option<(usize, usize)> {
    let start = json_number_start(bytes, marker + LOGIN_NONCE_MARKER.len())?;
    Some((start, numeric_value_end(bytes, start)?))
}

/// True when the slice between two fields stays at one object level: braces inside JSON
/// strings do not count, and leaving the enclosing object early disqualifies the pair.
fn same_json_level(bytes: &[u8], start: usize, end: usize) -> bool {
    if start > end || end > bytes.len() {
        return false;
    }
    let mut depth = 0_i32;
    let mut in_string = false;
    let mut escaped = false;
    for &byte in &bytes[start..end] {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0 && !in_string
}

fn push_candidate(
    output: &mut CandidateAccumulator,
    rank: CandidateRank,
    account: &[u8],
    nonce: &[u8],
    location: u64,
) {
    if !(5..=20).contains(&nonce.len()) {
        return;
    }
    let Ok(nonce_text) = std::str::from_utf8(nonce) else {
        return;
    };
    if nonce_text.parse::<u64>().is_err() {
        return;
    }

    let account_id = Zeroizing::new(String::from_utf8(account.to_vec()).expect("validated ASCII"));
    let nonce = Zeroizing::new(String::from_utf8(nonce.to_vec()).expect("validated ASCII"));
    let authorization = InventoryAuthorization::from_zeroizing(account_id, nonce);
    output.record(Candidate {
        rank,
        authorization,
        location,
    });
}

#[derive(Clone, Copy)]
pub(crate) struct Coverage {
    pub complete: bool,
    pub skipped_bytes: u64,
}

impl Coverage {
    #[cfg(test)]
    pub(crate) fn complete() -> Self {
        Self {
            complete: true,
            skipped_bytes: 0,
        }
    }
}

enum Agreement {
    None,
    Single(InventoryAuthorization),
    Multiple,
}

fn agreement(candidates: &CandidateAccumulator) -> Agreement {
    if candidates.url.overflowed || candidates.login.overflowed {
        return Agreement::None;
    }
    let mut agreed: Option<&CountedCandidate> = None;
    for url in &candidates.url.candidates {
        let shared = candidates.login.candidates.iter().any(|login| {
            login.authorization.account_id() == url.authorization.account_id()
                && login.authorization.nonce() == url.authorization.nonce()
        });
        if shared {
            if agreed.is_some() {
                return Agreement::Multiple;
            }
            agreed = Some(url);
        }
    }
    match agreed {
        None => Agreement::None,
        Some(candidate) => Agreement::Single(InventoryAuthorization::from_zeroizing(
            Zeroizing::new(candidate.authorization.account_id().to_owned()),
            Zeroizing::new(candidate.authorization.nonce().to_owned()),
        )),
    }
}

#[cfg(test)]
pub(crate) fn cross_rank_agreement(
    candidates: &CandidateAccumulator,
) -> Option<InventoryAuthorization> {
    match agreement(candidates) {
        Agreement::Single(authorization) => Some(authorization),
        Agreement::None | Agreement::Multiple => None,
    }
}

fn distinct_pair_count(candidates: &CandidateAccumulator) -> usize {
    let mut count = candidates.url.candidates.len();
    for login in &candidates.login.candidates {
        let shared = candidates.url.candidates.iter().any(|url| {
            url.authorization.account_id() == login.authorization.account_id()
                && url.authorization.nonce() == login.authorization.nonce()
        });
        if !shared {
            count += 1;
        }
    }
    count
}

fn confident_or_agreed(
    candidates: &mut CandidateAccumulator,
) -> Option<Result<InventoryAuthorization, AcquisitionError>> {
    let agreed = agreement(candidates);
    if matches!(agreed, Agreement::Multiple) {
        return Some(Err(AcquisitionError::AuthorizationAmbiguous));
    }
    if let Some(authorization) = candidates.take_confident_url() {
        if let Agreement::Single(single) = &agreed {
            if single.account_id() != authorization.account_id()
                || single.nonce() != authorization.nonce()
            {
                return Some(Err(AcquisitionError::AuthorizationAmbiguous));
            }
        }
        let conflict = candidates.login.candidates.iter().any(|candidate| {
            candidate.authorization.account_id() == authorization.account_id()
                && candidate.authorization.nonce() != authorization.nonce()
        });
        if conflict {
            return Some(Err(AcquisitionError::AuthorizationAmbiguous));
        }
        if candidates.login.overflowed {
            return Some(Err(AcquisitionError::AuthorizationAmbiguous));
        }
        return Some(Ok(authorization));
    }
    match agreed {
        Agreement::Single(authorization) => Some(Ok(authorization)),
        Agreement::None | Agreement::Multiple => None,
    }
}

pub(crate) fn select_with_coverage(
    mut candidates: CandidateAccumulator,
    coverage: Coverage,
) -> Result<InventoryAuthorization, AcquisitionError> {
    candidates.collapse_stale_nonces();
    candidates.drop_older_source();
    if let Some(decisive) = confident_or_agreed(&mut candidates) {
        return decisive;
    }
    if candidates.url.overflowed || candidates.url.candidates.len() > 1 {
        return Err(AcquisitionError::AuthorizationAmbiguous);
    }
    if let Some(candidate) = candidates.url.candidates.pop() {
        if !candidates.login.candidates.is_empty() {
            return Err(AcquisitionError::AuthorizationAmbiguous);
        }
        if candidates.login.overflowed {
            return Err(AcquisitionError::AuthorizationAmbiguous);
        }
        return if coverage.complete && coverage.skipped_bytes == 0 {
            Ok(candidate.authorization)
        } else {
            Err(AcquisitionError::AuthorizationUnconfirmed)
        };
    }
    if candidates.login.overflowed || candidates.login.candidates.len() > 1 {
        return Err(AcquisitionError::AuthorizationAmbiguous);
    }
    if let Some(candidate) = candidates.login.candidates.pop() {
        if !candidates.url.candidates.is_empty() {
            return Err(AcquisitionError::AuthorizationAmbiguous);
        }
        if candidates.url.overflowed {
            return Err(AcquisitionError::AuthorizationAmbiguous);
        }
        // Unlike the URL rule above, skipped bytes do not block a lone login pair. Since build
        // 2026.12.11 this response is often the only source, and on a Proton session 93 MB of
        // anonymous mappings answered every read with EIO: a clean read never happens there. A
        // hole that hid a newer nonce would cost one refused request, not a wrong inventory.
        return if coverage.complete {
            Ok(candidate.authorization)
        } else {
            Err(AcquisitionError::AuthorizationUnconfirmed)
        };
    }
    Err(AcquisitionError::AuthorizationNotFound)
}

#[cfg(test)]
fn select_candidate(
    candidates: CandidateAccumulator,
) -> Result<InventoryAuthorization, AcquisitionError> {
    select_with_coverage(candidates, Coverage::complete())
}

fn find_all<'a>(bytes: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    memmem::find_iter(bytes, needle)
}

fn is_account_id(value: &[u8]) -> bool {
    value.len() == 24 && value.iter().all(u8::is_ascii_hexdigit)
}

fn quoted_json_value(bytes: &[u8], mut cursor: usize) -> Option<(&[u8], usize)> {
    cursor = skip_ascii_whitespace(bytes, cursor);
    if bytes.get(cursor) != Some(&b':') {
        return None;
    }
    cursor = skip_ascii_whitespace(bytes, cursor + 1);
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    let value_start = cursor + 1;
    let quote = bytes[value_start..].iter().position(|byte| *byte == b'"')?;
    let value_end = value_start + quote;
    Some((&bytes[value_start..value_end], value_end + 1))
}

fn json_number_start(bytes: &[u8], mut cursor: usize) -> Option<usize> {
    cursor = skip_ascii_whitespace(bytes, cursor);
    if bytes.get(cursor) != Some(&b':') {
        return None;
    }
    Some(skip_ascii_whitespace(bytes, cursor + 1))
}

fn skip_ascii_whitespace(bytes: &[u8], mut cursor: usize) -> usize {
    while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
        cursor += 1;
    }
    cursor
}

fn numeric_value_end(bytes: &[u8], start: usize) -> Option<usize> {
    let digits = bytes[start..]
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 {
        return None;
    }
    let end = start + digits;
    match bytes.get(end) {
        Some(byte) if is_value_terminator(*byte) => Some(end),
        _ => None,
    }
}

fn is_value_terminator(byte: u8) -> bool {
    matches!(byte, b'&' | b'}' | b',' | b'"' | 0) || byte.is_ascii_whitespace()
}

/// Counts only: how much was looked at and how many distinct pairs were seen, never their bytes.
fn trace_scan(line: &str) {
    log::debug!("{line}");
}
fn candidate_counts(candidates: &CandidateAccumulator) -> (usize, usize, bool, usize, bool) {
    let url_max_copies = candidates
        .url
        .candidates
        .iter()
        .map(|candidate| candidate.locations.len())
        .max()
        .unwrap_or(0);
    (
        candidates.url.candidates.len(),
        url_max_copies,
        candidates.url.overflowed,
        candidates.login.candidates.len(),
        candidates.login.overflowed,
    )
}

fn trace_candidates(
    region_count: usize,
    sampled: usize,
    exhaustive: bool,
    candidates: &CandidateAccumulator,
) {
    let (url_pairs, url_max_copies, url_overflowed, login_pairs, login_overflowed) =
        candidate_counts(candidates);
    trace_scan(&format!(
        "[authorization] regions={region_count} sampled_bytes={sampled} exhaustive={exhaustive} url_pairs={url_pairs} url_max_copies={url_max_copies} url_overflowed={url_overflowed} login_pairs={login_pairs} login_overflowed={login_overflowed}"
    ));
}

fn wipe_bytes(bytes: &mut [u8]) {
    bytes.zeroize();
}

fn append_read_and_wipe(destination: &mut Vec<u8>, source: &mut [u8], read: usize) {
    debug_assert!(read <= source.len());
    destination.extend_from_slice(&source[..read]);
    wipe_bytes(source);
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::{
        Candidate, CandidateAccumulator, CandidateRank, ScanPolicy, append_read_and_wipe,
        collect_candidates, collect_candidates_at, select_candidate, wipe_bytes,
    };
    use crate::{
        AcquisitionError, GameProcess, InventoryAuthorization, MemoryReader, ReadableRegion,
        RegionScanPriority,
    };

    const URL: &[u8] = include_bytes!("../tests/fixtures/authorization-url-encoded.bin");
    const LOGIN: &[u8] = include_bytes!("../tests/fixtures/authorization-login-response.bin");
    const CURRENT_ACCOUNT: &str = "00112233445566778899aabb";
    const STALE_URL: &[u8] =
        b"?accountId=ffeeddccbbaa998877665544&nonce=222222222222222222&ct=synthetic";

    #[test]
    fn extracts_the_exact_synthetic_fixture_values() {
        let mut url_candidates = CandidateAccumulator::default();
        for offset in 0..3_u64 {
            collect_candidates_at(URL, offset, &mut url_candidates);
        }
        let url = select_candidate(url_candidates).unwrap();
        assert_eq!(url.account_id(), "00112233445566778899aabb");
        assert_eq!(url.nonce(), "123456789012345678");

        let mut login_candidates = CandidateAccumulator::default();
        collect_candidates(LOGIN, &mut login_candidates);
        let login = select_candidate(login_candidates).unwrap();
        assert_eq!(login.account_id(), "aabbccddeeff001122334455");
        assert_eq!(login.nonce(), "987654321012345678");
    }

    #[test]
    fn selection_returns_the_highest_ranked_complete_candidate() {
        let mut candidates = CandidateAccumulator::default();
        collect_candidates(LOGIN, &mut candidates);
        for offset in 0..3_u64 {
            collect_candidates_at(URL, offset, &mut candidates);
        }

        let selected = select_candidate(candidates).unwrap();
        assert_eq!(selected.account_id(), "00112233445566778899aabb");
    }

    #[test]
    fn a_re_login_keeps_the_newest_nonce_rather_than_refusing() {
        let mut candidates = CandidateAccumulator::default();
        for (nonce, location) in [
            // The dead session left behind by the mistyped password, still resident in the game's
            // memory, and copied more times than the live one purely by chance.
            ("123456789012345670", 0),
            ("123456789012345670", 1),
            ("123456789012345670", 2),
            ("123456789012345670", 3),
            ("123456789012345678", 4),
            ("123456789012345678", 5),
            ("123456789012345678", 6),
        ] {
            candidates.record(Candidate {
                rank: CandidateRank::UrlEncoded,
                authorization: InventoryAuthorization::from_zeroizing(
                    Zeroizing::new(CURRENT_ACCOUNT.to_owned()),
                    Zeroizing::new(nonce.to_owned()),
                ),
                location,
            });
        }

        let selected = select_candidate(candidates).unwrap();

        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    #[test]
    fn two_different_accounts_still_refuse() {
        let mut candidates = CandidateAccumulator::default();
        for (account, location) in [(CURRENT_ACCOUNT, 0), ("ffeeddccbbaa998877665544", 1)] {
            for copy in 0..4 {
                candidates.record(Candidate {
                    rank: CandidateRank::UrlEncoded,
                    authorization: InventoryAuthorization::from_zeroizing(
                        Zeroizing::new(account.to_owned()),
                        Zeroizing::new("123456789012345678".to_owned()),
                    ),
                    location: location * 10 + copy,
                });
            }
        }

        assert!(matches!(
            select_candidate(candidates),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn overlap_wipe_overwrites_contents_before_the_buffer_is_reused() {
        let mut overlap = b"synthetic-sensitive-overlap".to_vec();

        wipe_bytes(&mut overlap);

        assert!(overlap.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn read_buffer_copy_wipes_the_copied_prefix_and_stale_suffix() {
        let mut read_buffer = b"new-secretstale-secret".to_vec();
        let mut window = Vec::new();

        append_read_and_wipe(&mut window, &mut read_buffer, 10);

        assert_eq!(window, b"new-secret");
        assert!(read_buffer.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn adversarial_candidates_leave_bounded_per_rank_state() {
        let mut candidates = CandidateAccumulator::default();
        for index in 0..10_000_u64 {
            candidates.record(Candidate {
                rank: CandidateRank::UrlEncoded,
                authorization: InventoryAuthorization::from_zeroizing(
                    Zeroizing::new(format!("{index:024x}")),
                    Zeroizing::new(format!("{}", index + 100_000)),
                ),
                location: index,
            });
        }

        assert_eq!(candidates.retained_candidate_count(), 8);
        assert!(candidates.url.overflowed);
    }

    struct BudgetMemory {
        confident: Vec<u8>,
    }

    impl MemoryReader for BudgetMemory {
        fn readable_regions(
            &self,
            _process: &GameProcess,
        ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
            Ok(vec![
                ReadableRegion::classified(0x1000, 64, RegionScanPriority::WritableAnonymous),
                ReadableRegion::classified(
                    0x2000,
                    self.confident.len(),
                    RegionScanPriority::WritableAnonymous,
                ),
            ])
        }

        fn read_at(
            &self,
            _process: &GameProcess,
            address: u64,
            buffer: &mut [u8],
        ) -> Result<usize, AcquisitionError> {
            buffer.fill(0);
            if address >= 0x2000 {
                let offset = usize::try_from(address - 0x2000).unwrap();
                let len = self
                    .confident
                    .len()
                    .saturating_sub(offset)
                    .min(buffer.len());
                buffer[..len].copy_from_slice(&self.confident[offset..offset + len]);
            }
            Ok(buffer.len())
        }
    }

    #[test]
    fn fallback_reaches_regions_beyond_the_preferred_budget() {
        let memory = BudgetMemory {
            confident: [URL, URL, URL].concat(),
        };
        let scanner = super::AuthorizationScanner::new(64);

        let result = scanner.scan_with_policy(
            &memory,
            &GameProcess::new(7),
            ScanPolicy {
                preferred_bytes: 64,
                fallback_bytes: 512,
                max_preferred_region_bytes: 128,
                fallback_sample_bytes: 512,
            },
        );

        assert!(result.is_ok());
    }

    struct TierMemory {
        regions: Vec<(ReadableRegion, Vec<u8>)>,
    }

    impl MemoryReader for TierMemory {
        fn readable_regions(
            &self,
            _process: &GameProcess,
        ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
            Ok(self.regions.iter().map(|(region, _)| *region).collect())
        }

        fn read_at(
            &self,
            _process: &GameProcess,
            address: u64,
            buffer: &mut [u8],
        ) -> Result<usize, AcquisitionError> {
            let (region, bytes) = self
                .regions
                .iter()
                .find(|(region, _)| {
                    address >= region.start()
                        && address < region.start() + u64::try_from(region.len()).unwrap()
                })
                .unwrap();
            let offset = usize::try_from(address - region.start()).unwrap();
            buffer.fill(0);
            let len = bytes.len().saturating_sub(offset).min(buffer.len());
            buffer[..len].copy_from_slice(&bytes[offset..offset + len]);
            Ok(buffer.len())
        }
    }

    fn tier_policy() -> ScanPolicy {
        ScanPolicy {
            preferred_bytes: 4096,
            fallback_bytes: 4096,
            max_preferred_region_bytes: 4096,
            fallback_sample_bytes: 4096,
        }
    }

    #[test]
    fn four_fallback_copies_outvote_three_preferred_stale_copies() {
        let memory = TierMemory {
            regions: vec![
                (
                    ReadableRegion::classified(
                        0x1000,
                        STALE_URL.len() * 3,
                        RegionScanPriority::WritableAnonymous,
                    ),
                    [STALE_URL, STALE_URL, STALE_URL].concat(),
                ),
                (
                    ReadableRegion::classified(
                        0x3000,
                        URL.len() * 4,
                        RegionScanPriority::FileBacked,
                    ),
                    [URL, URL, URL, URL].concat(),
                ),
            ],
        };

        let authorization = super::AuthorizationScanner::new(4096)
            .scan_with_policy(&memory, &GameProcess::new(7), tier_policy())
            .unwrap();

        assert_eq!(authorization.account_id(), CURRENT_ACCOUNT);
    }

    #[test]
    fn four_fallback_stale_copies_outvote_three_preferred_current_copies() {
        let memory = TierMemory {
            regions: vec![
                (
                    ReadableRegion::classified(
                        0x1000,
                        URL.len() * 3,
                        RegionScanPriority::WritableAnonymous,
                    ),
                    [URL, URL, URL].concat(),
                ),
                (
                    ReadableRegion::classified(
                        0x3000,
                        STALE_URL.len() * 4,
                        RegionScanPriority::FileBacked,
                    ),
                    [STALE_URL, STALE_URL, STALE_URL, STALE_URL].concat(),
                ),
            ],
        };

        let authorization = super::AuthorizationScanner::new(4096)
            .scan_with_policy(&memory, &GameProcess::new(7), tier_policy())
            .unwrap();

        assert_eq!(authorization.account_id(), "ffeeddccbbaa998877665544");
    }

    struct SparseRangeMemory {
        len: usize,
        candidate_offset: usize,
        candidate: Vec<u8>,
    }

    impl MemoryReader for SparseRangeMemory {
        fn readable_regions(
            &self,
            _process: &GameProcess,
        ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
            Ok(vec![ReadableRegion::classified(
                0x10_0000,
                self.len,
                RegionScanPriority::FileBacked,
            )])
        }

        fn read_at(
            &self,
            _process: &GameProcess,
            address: u64,
            buffer: &mut [u8],
        ) -> Result<usize, AcquisitionError> {
            let read_start = usize::try_from(address - 0x10_0000).unwrap();
            let read_end = read_start + buffer.len();
            let candidate_end = self.candidate_offset + self.candidate.len();
            buffer.fill(0);
            let overlap_start = read_start.max(self.candidate_offset);
            let overlap_end = read_end.min(candidate_end);
            if overlap_start < overlap_end {
                let source_start = overlap_start - self.candidate_offset;
                let destination_start = overlap_start - read_start;
                let len = overlap_end - overlap_start;
                buffer[destination_start..destination_start + len]
                    .copy_from_slice(&self.candidate[source_start..source_start + len]);
            }
            Ok(buffer.len())
        }
    }

    fn sparse_policy(fallback_bytes: usize) -> ScanPolicy {
        ScanPolicy {
            preferred_bytes: 0,
            fallback_bytes,
            max_preferred_region_bytes: 0,
            fallback_sample_bytes: 4 * 1024 * 1024,
        }
    }

    #[test]
    fn fallback_samples_beyond_the_first_four_mebibytes() {
        let candidate = [URL, URL, URL].concat();
        let memory = SparseRangeMemory {
            len: 20 * 1024 * 1024,
            candidate_offset: 5 * 1024 * 1024,
            candidate,
        };

        assert!(
            super::AuthorizationScanner::new(1024 * 1024)
                .scan_with_policy(
                    &memory,
                    &GameProcess::new(7),
                    sparse_policy(16 * 1024 * 1024),
                )
                .is_ok()
        );
    }

    #[test]
    fn fallback_samples_near_the_tail_of_a_large_region() {
        let candidate = [URL, URL, URL].concat();
        let len = 20 * 1024 * 1024;
        let memory = SparseRangeMemory {
            len,
            candidate_offset: len - candidate.len() - 128,
            candidate,
        };

        assert!(
            super::AuthorizationScanner::new(1024 * 1024)
                .scan_with_policy(
                    &memory,
                    &GameProcess::new(7),
                    sparse_policy(12 * 1024 * 1024),
                )
                .is_ok()
        );
    }

    fn login_bytes(account: &str, nonce: &str) -> Vec<u8> {
        format!(r#"{{"id":"{account}","Nonce":{nonce}}}"#).into_bytes()
    }

    fn login_bytes_nonce_first(account: &str, nonce: &str) -> Vec<u8> {
        format!(r#"{{"Nonce":{nonce},"BuildLabel":"2026.12.11.09.19","id":"{account}"}}"#)
            .into_bytes()
    }

    #[test]
    fn collects_login_candidate_when_nonce_precedes_id() {
        let mut candidates = CandidateAccumulator::default();
        collect_candidates(
            &login_bytes_nonce_first(CURRENT_ACCOUNT, "987654321012345678"),
            &mut candidates,
        );

        let selected = select_candidate(candidates).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "987654321012345678");
    }

    #[test]
    fn nonce_first_ignores_an_id_nested_in_another_object() {
        let nested = "aabbccddeeff001122334455";
        let bytes = format!(
            r#"{{"groups":[{{"id":"{nested}"}}],"Nonce":987654321012345678,"BuildLabel":"x","id":"{CURRENT_ACCOUNT}"}}"#
        );

        let mut candidates = CandidateAccumulator::default();
        collect_candidates(bytes.as_bytes(), &mut candidates);

        let selected = select_candidate(candidates).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
    }

    #[test]
    fn a_nested_nonce_does_not_hide_the_one_beside_the_id() {
        for bytes in [
            format!(
                r#"{{"id":"{CURRENT_ACCOUNT}","nested":{{"Nonce":222222222222222222}},"Nonce":123456789012345678}}"#
            ),
            format!(
                r#"{{"Nonce":123456789012345678,"nested":{{"Nonce":222222222222222222}},"id":"{CURRENT_ACCOUNT}"}}"#
            ),
        ] {
            let mut candidates = CandidateAccumulator::default();
            collect_candidates(bytes.as_bytes(), &mut candidates);

            let selected = select_candidate(candidates).unwrap();
            assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
            assert_eq!(selected.nonce(), "123456789012345678");
        }
    }

    fn url_bytes(account: &str, nonce: &str) -> Vec<u8> {
        format!(r#"?accountId={account}&nonce={nonce}&ct=synthetic"#).into_bytes()
    }

    fn record_pair(
        candidates: &mut CandidateAccumulator,
        rank: CandidateRank,
        account: &str,
        nonce: &str,
        location: u64,
    ) {
        candidates.record(Candidate {
            rank,
            authorization: InventoryAuthorization::from_zeroizing(
                Zeroizing::new(account.to_owned()),
                Zeroizing::new(nonce.to_owned()),
            ),
            location,
        });
    }

    #[test]
    fn agreement_finds_the_pair_present_in_both_ranks() {
        let mut candidates = CandidateAccumulator::default();
        collect_candidates_at(
            &url_bytes(CURRENT_ACCOUNT, "123456789012345678"),
            0,
            &mut candidates,
        );
        collect_candidates_at(
            &login_bytes(CURRENT_ACCOUNT, "123456789012345678"),
            4096,
            &mut candidates,
        );

        let agreed = super::cross_rank_agreement(&candidates).unwrap();
        assert_eq!(agreed.account_id(), CURRENT_ACCOUNT);
        assert_eq!(agreed.nonce(), "123456789012345678");
    }

    #[test]
    fn agreement_rejects_same_account_with_different_nonces() {
        let mut candidates = CandidateAccumulator::default();
        collect_candidates_at(
            &url_bytes(CURRENT_ACCOUNT, "123456789012345678"),
            0,
            &mut candidates,
        );
        collect_candidates_at(
            &login_bytes(CURRENT_ACCOUNT, "987654321012345678"),
            4096,
            &mut candidates,
        );

        assert!(super::cross_rank_agreement(&candidates).is_none());
    }

    #[test]
    fn agreement_rejects_different_accounts() {
        let mut candidates = CandidateAccumulator::default();
        collect_candidates_at(
            &url_bytes(CURRENT_ACCOUNT, "123456789012345678"),
            0,
            &mut candidates,
        );
        collect_candidates_at(
            &login_bytes("ffeeddccbbaa998877665544", "123456789012345678"),
            4096,
            &mut candidates,
        );

        assert!(super::cross_rank_agreement(&candidates).is_none());
    }

    #[test]
    fn covered_single_url_copy_selects() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );

        let selected =
            super::select_with_coverage(candidates, super::Coverage::complete()).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    #[test]
    fn covered_two_copy_singleton_selects() {
        let mut candidates = CandidateAccumulator::default();
        for location in [0, 1] {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                "123456789012345678",
                location,
            );
        }

        let selected =
            super::select_with_coverage(candidates, super::Coverage::complete()).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
    }

    #[test]
    fn login_pair_with_unreadable_holes_selects() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );

        let selected = super::select_with_coverage(
            candidates,
            super::Coverage {
                complete: true,
                skipped_bytes: 1024,
            },
        )
        .unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    #[test]
    fn login_pair_on_incomplete_coverage_stays_unconfirmed() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );

        assert!(matches!(
            super::select_with_coverage(
                candidates,
                super::Coverage {
                    complete: false,
                    skipped_bytes: 0
                },
            ),
            Err(AcquisitionError::AuthorizationUnconfirmed)
        ));
    }

    #[test]
    fn truncated_singleton_stays_unconfirmed() {
        // A partial scan cannot promote a lone pair.
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );

        assert!(matches!(
            super::select_with_coverage(
                candidates,
                super::Coverage {
                    complete: false,
                    skipped_bytes: 0
                },
            ),
            Err(AcquisitionError::AuthorizationUnconfirmed)
        ));
    }

    #[test]
    fn skipped_bytes_keep_singleton_unconfirmed() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );

        assert!(matches!(
            super::select_with_coverage(
                candidates,
                super::Coverage {
                    complete: true,
                    skipped_bytes: 1024
                },
            ),
            Err(AcquisitionError::AuthorizationUnconfirmed)
        ));
    }

    #[test]
    fn covered_two_accounts_stay_ambiguous() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            "ffeeddccbbaa998877665544",
            "123456789012345678",
            1,
        );

        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn overflowed_candidates_stay_ambiguous() {
        let mut candidates = CandidateAccumulator::default();
        for index in 0..9_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                &format!("{index:024x}"),
                &format!("{}", index + 100_000),
                index,
            );
        }

        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn covered_empty_scan_is_not_found() {
        assert!(matches!(
            super::select_with_coverage(
                CandidateAccumulator::default(),
                super::Coverage::complete()
            ),
            Err(AcquisitionError::AuthorizationNotFound)
        ));
    }

    #[test]
    fn stale_mix_resolves_to_the_login_confirmed_nonce() {
        let mut candidates = CandidateAccumulator::default();
        for location in [0, 1] {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                "123456789012345670",
                location,
            );
        }
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            2,
        );
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "123456789012345678",
            4096,
        );

        let selected =
            super::select_with_coverage(candidates, super::Coverage::complete()).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    fn single_region_policy(fallback_bytes: usize) -> ScanPolicy {
        ScanPolicy {
            preferred_bytes: 4096,
            fallback_bytes,
            max_preferred_region_bytes: 4096,
            fallback_sample_bytes: 4096,
        }
    }

    fn file_backed_memory(bytes: Vec<u8>) -> TierMemory {
        TierMemory {
            regions: vec![(
                ReadableRegion::classified(0x1000, bytes.len(), RegionScanPriority::FileBacked),
                bytes,
            )],
        }
    }

    /// Three stale URL copies for the current account in the anonymous region the budget reads
    /// first, its newer login response in the file-backed region the budget reaches next, and
    /// `rest` in a region only the drain reaches.
    fn staged_stale_url_memory(rest: &[(usize, &[u8])]) -> TierMemory {
        let stale = url_bytes(CURRENT_ACCOUNT, "100000000000000000");
        let login = login_bytes(CURRENT_ACCOUNT, "200000000000000000");
        TierMemory {
            regions: vec![
                region_with(
                    0x1000,
                    RegionScanPriority::WritableAnonymous,
                    &[(0, &stale), (256, &stale), (512, &stale)],
                ),
                region_with(0x3000, RegionScanPriority::FileBacked, &[(0, &login)]),
                region_with(0x5000, RegionScanPriority::FileBacked, rest),
            ],
        }
    }

    /// A 4 KiB region with each copy written at its offset.
    fn region_with(
        start: u64,
        priority: RegionScanPriority,
        copies: &[(usize, &[u8])],
    ) -> (ReadableRegion, Vec<u8>) {
        let mut bytes = vec![0_u8; 4096];
        for (offset, copy) in copies {
            bytes[*offset..*offset + copy.len()].copy_from_slice(copy);
        }
        (
            ReadableRegion::classified(start, bytes.len(), priority),
            bytes,
        )
    }

    #[test]
    fn rescan_conflict_collapses_to_newer_nonce() {
        let stale = url_bytes(CURRENT_ACCOUNT, "123456789012345670");
        let current = url_bytes(CURRENT_ACCOUNT, "123456789012345678");
        let mut bytes = vec![0_u8; 12_288];
        for (offset, copy) in [(0, &stale), (256, &stale), (512, &stale), (8192, &current)] {
            bytes[offset..offset + copy.len()].copy_from_slice(copy);
        }
        let authorization = super::AuthorizationScanner::new(4096)
            .scan_with_policy(
                &file_backed_memory(bytes),
                &GameProcess::new(7),
                single_region_policy(4096),
            )
            .unwrap();
        assert_eq!(authorization.account_id(), CURRENT_ACCOUNT);
        assert_eq!(authorization.nonce(), "123456789012345678");
    }

    #[test]
    fn nine_same_account_overflow_refuses() {
        let mut candidates = CandidateAccumulator::default();
        for index in 0..9_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                &format!("{}", 100_000 + index),
                index,
            );
        }
        assert!(candidates.url.overflowed);
        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn recomputed_coverage_promotes_lone_pair() {
        let single = url_bytes(CURRENT_ACCOUNT, "123456789012345678");
        let mut bytes = vec![0_u8; 8192];
        bytes[..single.len()].copy_from_slice(&single);
        let selected = super::AuthorizationScanner::new(4096)
            .scan_with_policy(
                &file_backed_memory(bytes),
                &GameProcess::new(7),
                single_region_policy(4096),
            )
            .unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    #[test]
    fn skipped_singleton_stays_unconfirmed() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );
        assert!(matches!(
            super::select_with_coverage(
                candidates,
                super::Coverage {
                    complete: true,
                    skipped_bytes: 1
                },
            ),
            Err(AcquisitionError::AuthorizationUnconfirmed)
        ));
    }

    #[test]
    fn sightings_elect_twenty_over_sixteen() {
        let mut candidates = CandidateAccumulator::default();
        for location in 0..20_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                "123456789012345678",
                location,
            );
        }
        for location in 0..16_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                "ffeeddccbbaa998877665544",
                "123456789012345678",
                1000 + location,
            );
        }
        let selected =
            super::select_with_coverage(candidates, super::Coverage::complete()).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
    }

    #[test]
    fn same_account_cross_rank_newer_nonce_wins() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "987654321012345678",
            4096,
        );
        let selected =
            super::select_with_coverage(candidates, super::Coverage::complete()).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "987654321012345678");
    }

    #[test]
    fn matching_url_and_login_pairs_select_with_skipped_bytes() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "123456789012345678",
            4096,
        );

        let selected = super::select_with_coverage(
            candidates,
            super::Coverage {
                complete: true,
                skipped_bytes: 1024,
            },
        )
        .unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    #[test]
    fn stale_url_copy_yields_to_the_current_login_response() {
        let mut candidates = CandidateAccumulator::default();
        for location in [0, 1] {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                "123456789012345670",
                location,
            );
        }
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "123456789012345678",
            4096,
        );

        let selected = super::select_with_coverage(
            candidates,
            super::Coverage {
                complete: true,
                skipped_bytes: 1024,
            },
        )
        .unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    #[test]
    fn cross_rank_different_accounts_still_select() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            "ffeeddccbbaa998877665544",
            "123456789012345678",
            4096,
        );
        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    /// Each account's newer nonce sits in the other source. Dropping the older copies leaves one
    /// confident URL, which must not settle a choice between two accounts.
    #[test]
    fn crossed_nonces_never_choose_between_two_accounts() {
        let other = "ffeeddccbbaa998877665544";
        let mut candidates = CandidateAccumulator::default();
        for location in 0..3_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                "100000000000000000",
                location,
            );
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                other,
                "200000000000000000",
                16 + location,
            );
        }
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "200000000000000000",
            4096,
        );
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            other,
            "100000000000000000",
            8192,
        );

        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    /// A confident URL for one account and an agreed pair for another refuse; dropping the
    /// confident URL as stale must not leave the agreed pair standing alone.
    #[test]
    fn a_stale_confident_url_still_refuses_beside_another_accounts_agreed_pair() {
        let other = "ffeeddccbbaa998877665544";
        let mut candidates = CandidateAccumulator::default();
        for location in 0..3_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                "100000000000000000",
                location,
            );
        }
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            other,
            "200000000000000000",
            16,
        );
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "200000000000000000",
            4096,
        );
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            other,
            "200000000000000000",
            8192,
        );

        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    /// The case above, found in stages: the budget reads the stale URL copies and the login
    /// response, and only the drain reaches the other account's agreed pair.
    #[test]
    fn a_stale_confident_url_still_refuses_another_account_found_by_the_drain() {
        let other = "ffeeddccbbaa998877665544";
        let memory = staged_stale_url_memory(&[
            (0, &url_bytes(other, "200000000000000000")),
            (512, &login_bytes(other, "200000000000000000")),
        ]);

        assert!(matches!(
            super::AuthorizationScanner::new(4096).scan_with_policy(
                &memory,
                &GameProcess::new(7),
                tier_policy()
            ),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    /// Three stale URL copies conflict with the newer login response until the URL is dropped
    /// as the older source, so the scan must not settle on that conflict between stages.
    #[test]
    fn stale_url_copies_yield_to_the_login_response_across_scan_stages() {
        let authorization = super::AuthorizationScanner::new(4096)
            .scan_with_policy(
                &staged_stale_url_memory(&[]),
                &GameProcess::new(7),
                tier_policy(),
            )
            .unwrap();

        assert_eq!(authorization.account_id(), CURRENT_ACCOUNT);
        assert_eq!(authorization.nonce(), "200000000000000000");
    }

    #[test]
    fn confident_url_yielding_to_a_different_agreed_pair_refuses() {
        let mut candidates = CandidateAccumulator::default();
        for location in 0..3_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                "123456789012345678",
                location,
            );
        }
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            "ffeeddccbbaa998877665544",
            "987654321012345678",
            3,
        );
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            "ffeeddccbbaa998877665544",
            "987654321012345678",
            4096,
        );
        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn url_singleton_with_login_overflow_refuses() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );
        for index in 0..9_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::LoginResponse,
                &format!("{index:024x}"),
                &format!("{}", index + 100_000),
                4096 + index,
            );
        }
        assert!(candidates.login.overflowed);
        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn login_singleton_with_url_overflow_refuses() {
        let mut candidates = CandidateAccumulator::default();
        for index in 0..9_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                &format!("{index:024x}"),
                &format!("{}", index + 100_000),
                index,
            );
        }
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "123456789012345678",
            4096,
        );
        assert!(candidates.url.overflowed);
        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }
}

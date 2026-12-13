use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};
use wox_plugin::{
    Context, DbExecOption, DbQueryOption, DbScope, DbStatement, HttpFetchOption, LogLevel, WoxApi,
};

pub const CATALOG_DB: &str = "radio_catalog";
pub const REFRESH_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
pub const RETRY_INTERVAL_MS: i64 = 5 * 60 * 1000;
const ENDPOINT: &str = "https://de1.api.radio-browser.info/json/stations/search";
const QUICK_LIMIT: usize = 500;
const PAGE_SIZE: usize = 5000;
const MAX_PAGES: usize = 4;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Station {
    pub stationuuid: String,
    pub name: String,
    pub url_resolved: String,
    pub countrycode: String,
    pub country: String,
    pub language: String,
    pub tags: String,
    pub bitrate: i64,
    pub favicon: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StationFilter {
    pub genre: Option<String>,
    pub country: Option<String>,
    pub language: Option<String>,
}

impl StationFilter {
    pub fn is_empty(&self) -> bool {
        self.genre.is_none() && self.country.is_none() && self.language.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectoryCategory {
    pub name: String,
    pub stationcount: i64,
    pub iso_3166_1: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Categories {
    pub tags: Vec<DirectoryCategory>,
    pub countries: Vec<DirectoryCategory>,
    pub languages: Vec<DirectoryCategory>,
}

#[derive(Debug, Clone, Default)]
pub struct CatalogMeta {
    pub updated_at_ms: i64,
    pub stage: String,
    pub count: i64,
}

fn split_labels(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn normalize_list(value: &str) -> String {
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for item in split_labels(value) {
        if seen.insert(item.clone()) {
            items.push(item);
        }
    }
    if items.is_empty() {
        String::new()
    } else {
        format!(",{},", items.join(","))
    }
}

pub fn matches_filter(station: &Station, filter: &StationFilter) -> bool {
    let has = |values: &str, target: &str| {
        values
            .split(',')
            .any(|item| item.trim().eq_ignore_ascii_case(target))
    };
    filter
        .genre
        .as_deref()
        .map(|g| has(&station.tags, g))
        .unwrap_or(true)
        && filter
            .country
            .as_deref()
            .map(|c| station.countrycode.eq_ignore_ascii_case(c))
            .unwrap_or(true)
        && filter
            .language
            .as_deref()
            .map(|l| has(&station.language, l))
            .unwrap_or(true)
}

pub fn matches_saved_station(station: &Station, filter: &StationFilter, term: &str) -> bool {
    if !matches_filter(station, filter) {
        return false;
    }
    let term = term.trim().to_ascii_lowercase();
    if term.is_empty() {
        return true;
    }
    station.name.to_ascii_lowercase().contains(&term)
        || split_labels(&station.tags)
            .iter()
            .any(|tag| tag.contains(&term))
}

pub fn choose_station<'a>(
    stations: &'a [Station],
    filter: &StationFilter,
    current_id: &str,
    outside: bool,
    seed: usize,
) -> Option<&'a Station> {
    let has_filter = !filter.is_empty();
    let candidates: Vec<&Station> = stations
        .iter()
        .filter(|s| {
            s.stationuuid != current_id
                && if outside && has_filter {
                    !matches_filter(s, filter)
                } else {
                    matches_filter(s, filter)
                }
        })
        .collect();
    if candidates.is_empty() {
        None
    } else {
        Some(candidates[seed % candidates.len()])
    }
}

#[derive(Deserialize)]
struct RawStation {
    #[serde(default)]
    stationuuid: Value,
    #[serde(default)]
    name: Value,
    #[serde(default)]
    url_resolved: Value,
    #[serde(default)]
    countrycode: Value,
    #[serde(default)]
    country: Value,
    #[serde(default)]
    language: Value,
    #[serde(default)]
    tags: Value,
    #[serde(default)]
    bitrate: Value,
    #[serde(default)]
    favicon: Value,
}

pub fn parse_stations(raw_json: &str) -> Result<Vec<Station>, String> {
    let items: Vec<RawStation> =
        serde_json::from_str(raw_json).map_err(|e| format!("invalid station list: {e}"))?;
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(items.len().min(PAGE_SIZE));
    for item in items {
        let uuid = item.stationuuid.as_str().unwrap_or_default().trim();
        let name = item.name.as_str().unwrap_or_default().trim();
        let url = item.url_resolved.as_str().unwrap_or_default().trim();
        let lower_url = url.to_ascii_lowercase();
        if uuid.is_empty()
            || name.is_empty()
            || (!lower_url.starts_with("http://") && !lower_url.starts_with("https://"))
        {
            continue;
        }
        if !seen.insert(uuid.to_string()) {
            continue;
        }
        out.push(Station {
            stationuuid: uuid.to_string(),
            name: name.to_string(),
            url_resolved: url.to_string(),
            countrycode: item
                .countrycode
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_ascii_uppercase(),
            country: item.country.as_str().unwrap_or_default().to_string(),
            language: item.language.as_str().unwrap_or_default().to_string(),
            tags: item.tags.as_str().unwrap_or_default().to_string(),
            bitrate: item.bitrate.as_i64().unwrap_or(0).max(0),
            favicon: item.favicon.as_str().unwrap_or_default().to_string(),
        });
    }
    Ok(out)
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn pseudo_random_usize(salt: u64) -> usize {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    let mut x = nanos ^ salt.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    x as usize
}

pub fn ensure_schema(ctx: &Context, api: &WoxApi) -> Result<(), String> {
    let stmts = vec![
        DbStatement::new(
            "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            vec![],
        ),
        DbStatement::new(
            "CREATE TABLE IF NOT EXISTS stations (
                rank INTEGER NOT NULL,
                stationuuid TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                name_lower TEXT NOT NULL,
                url_resolved TEXT NOT NULL,
                countrycode TEXT NOT NULL,
                country TEXT NOT NULL,
                language TEXT NOT NULL,
                languages_norm TEXT NOT NULL,
                tags TEXT NOT NULL,
                tags_norm TEXT NOT NULL,
                bitrate INTEGER NOT NULL,
                favicon TEXT NOT NULL
            )",
            vec![],
        ),
        DbStatement::new(
            "CREATE INDEX IF NOT EXISTS idx_stations_rank ON stations(rank)",
            vec![],
        ),
        DbStatement::new(
            "CREATE INDEX IF NOT EXISTS idx_stations_country ON stations(countrycode, rank)",
            vec![],
        ),
        DbStatement::new(
            "CREATE TABLE IF NOT EXISTS categories (
                kind TEXT NOT NULL,
                value TEXT NOT NULL,
                name TEXT NOT NULL,
                stationcount INTEGER NOT NULL,
                PRIMARY KEY(kind, value)
            )",
            vec![],
        ),
    ];
    let res = api.db_exec(
        ctx,
        DbExecOption::batch(CATALOG_DB, stmts).scope(DbScope::Cache),
    );
    if !res.success {
        return Err(res.err_msg);
    }
    Ok(())
}

pub fn load_meta_and_categories(
    ctx: &Context,
    api: &WoxApi,
) -> Result<(CatalogMeta, Categories), String> {
    ensure_schema(ctx, api)?;
    let meta_res = api.db_query(
        ctx,
        DbQueryOption::new(CATALOG_DB, "SELECT key, value FROM meta").scope(DbScope::Cache),
    );
    if !meta_res.success {
        return Err(meta_res.err_msg);
    }
    let mut meta = CatalogMeta::default();
    for row in meta_res.rows {
        let key = row.first().and_then(|v| v.as_str()).unwrap_or_default();
        let val = row.get(1).and_then(|v| v.as_str()).unwrap_or_default();
        match key {
            "updated_at_ms" => meta.updated_at_ms = val.parse().unwrap_or(0),
            "stage" => meta.stage = val.to_string(),
            "count" => meta.count = val.parse().unwrap_or(0),
            _ => {}
        }
    }

    let count_res = api.db_query(
        ctx,
        DbQueryOption::new(CATALOG_DB, "SELECT COUNT(*) FROM stations").scope(DbScope::Cache),
    );
    if count_res.success {
        if let Some(cnt) = count_res
            .rows
            .first()
            .and_then(|r| r.first())
            .and_then(|v| v.as_i64())
        {
            meta.count = cnt;
        }
    }

    let mut categories = load_categories_table(ctx, api)?;
    if meta.count > 0
        && categories.tags.is_empty()
        && categories.countries.is_empty()
        && categories.languages.is_empty()
    {
        // Rebuild categories once if stations were pre-populated directly in SQLite.
        rebuild_categories_from_stations(ctx, api)?;
        categories = load_categories_table(ctx, api)?;
    }
    Ok((meta, categories))
}

fn load_categories_table(ctx: &Context, api: &WoxApi) -> Result<Categories, String> {
    let cat_res = api.db_query(
        ctx,
        DbQueryOption::new(
            CATALOG_DB,
            "SELECT kind, value, name, stationcount FROM categories ORDER BY stationcount DESC, name ASC",
        )
        .scope(DbScope::Cache),
    );
    if !cat_res.success {
        return Err(cat_res.err_msg);
    }

    let mut categories = Categories::default();
    for row in cat_res.rows {
        let kind = row.first().and_then(|v| v.as_str()).unwrap_or_default();
        let value = row.get(1).and_then(|v| v.as_str()).unwrap_or_default();
        let name = row.get(2).and_then(|v| v.as_str()).unwrap_or_default();
        let count = row.get(3).and_then(|v| v.as_i64()).unwrap_or(0);
        match kind {
            "tag" => categories.tags.push(DirectoryCategory {
                name: value.to_string(),
                stationcount: count,
                iso_3166_1: None,
            }),
            "country" => categories.countries.push(DirectoryCategory {
                name: name.to_string(),
                stationcount: count,
                iso_3166_1: Some(value.to_string()),
            }),
            "language" => categories.languages.push(DirectoryCategory {
                name: value.to_string(),
                stationcount: count,
                iso_3166_1: None,
            }),
            _ => {}
        }
    }
    Ok(categories)
}

fn rebuild_categories_from_stations(ctx: &Context, api: &WoxApi) -> Result<(), String> {
    let res = api.db_query(
        ctx,
        DbQueryOption::new(
            CATALOG_DB,
            "SELECT countrycode, country, language, tags FROM stations",
        )
        .scope(DbScope::Cache),
    );
    if !res.success {
        return Err(res.err_msg);
    }
    let mut stations = Vec::with_capacity(res.rows.len());
    for row in res.rows {
        stations.push(Station {
            countrycode: row
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            country: row
                .get(1)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            language: row
                .get(2)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            tags: row
                .get(3)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            ..Default::default()
        });
    }
    write_categories(ctx, api, &stations)
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn build_filter_where(
    search: &str,
    filter: &StationFilter,
    outside: bool,
    exclude_id: Option<&str>,
) -> (String, Vec<Value>) {
    let mut clauses = Vec::new();
    let mut args = Vec::new();

    if let Some(genre) = filter.genre.as_deref().filter(|s| !s.is_empty()) {
        clauses.push("tags_norm LIKE ? ESCAPE '\\'".to_string());
        args.push(json!(format!(
            "%,{},%",
            escape_like(&genre.to_ascii_lowercase())
        )));
    }
    if let Some(country) = filter.country.as_deref().filter(|s| !s.is_empty()) {
        clauses.push("countrycode = ?".to_string());
        args.push(json!(country.to_ascii_uppercase()));
    }
    if let Some(language) = filter.language.as_deref().filter(|s| !s.is_empty()) {
        clauses.push("languages_norm LIKE ? ESCAPE '\\'".to_string());
        args.push(json!(format!(
            "%,{},%",
            escape_like(&language.to_ascii_lowercase())
        )));
    }

    let filter_sql = if clauses.is_empty() {
        String::new()
    } else if outside {
        format!("NOT ({})", clauses.join(" AND "))
    } else {
        clauses.join(" AND ")
    };

    let mut all_clauses = Vec::new();
    if !filter_sql.is_empty() {
        all_clauses.push(filter_sql);
    }
    if let Some(id) = exclude_id.filter(|s| !s.is_empty()) {
        all_clauses.push("stationuuid != ?".to_string());
        args.push(json!(id));
    }
    let term = search.trim().to_ascii_lowercase();
    if !term.is_empty() {
        let pattern = format!("%{}%", escape_like(&term));
        all_clauses
            .push("(name_lower LIKE ? ESCAPE '\\' OR tags_norm LIKE ? ESCAPE '\\')".to_string());
        args.push(json!(pattern));
        args.push(json!(pattern));
    }

    if all_clauses.is_empty() {
        (String::new(), args)
    } else {
        (format!("WHERE {}", all_clauses.join(" AND ")), args)
    }
}

fn row_to_station(row: &[Value]) -> Station {
    Station {
        stationuuid: row
            .first()
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        name: row
            .get(1)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        url_resolved: row
            .get(2)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        countrycode: row
            .get(3)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        country: row
            .get(4)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        language: row
            .get(5)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        tags: row
            .get(6)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        bitrate: row.get(7).and_then(|v| v.as_i64()).unwrap_or(0),
        favicon: row
            .get(8)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
    }
}

pub fn query_stations(
    ctx: &Context,
    api: &WoxApi,
    search: &str,
    filter: &StationFilter,
    limit: usize,
) -> Vec<Station> {
    let (where_sql, mut args) = build_filter_where(search, filter, false, None);
    args.push(json!(limit as i64));
    let sql = format!(
        "SELECT stationuuid, name, url_resolved, countrycode, country, language, tags, bitrate, favicon
         FROM stations {where_sql} ORDER BY rank ASC LIMIT ?"
    );
    let res = api.db_query(
        ctx,
        DbQueryOption::new(CATALOG_DB, sql)
            .args(args)
            .scope(DbScope::Cache),
    );
    if !res.success {
        return Vec::new();
    }
    res.rows.iter().map(|r| row_to_station(r)).collect()
}

pub fn find_station_result(
    ctx: &Context,
    api: &WoxApi,
    uuid: &str,
) -> Result<Option<Station>, String> {
    let res = api.db_query(
        ctx,
        DbQueryOption::new(
            CATALOG_DB,
            "SELECT stationuuid, name, url_resolved, countrycode, country, language, tags, bitrate, favicon
             FROM stations WHERE stationuuid = ? LIMIT 1",
        )
        .args(vec![json!(uuid)])
        .scope(DbScope::Cache),
    );
    if !res.success {
        return Err(res.err_msg);
    }
    Ok(res.rows.first().map(|r| row_to_station(r)))
}

pub fn find_station(ctx: &Context, api: &WoxApi, uuid: &str) -> Option<Station> {
    find_station_result(ctx, api, uuid).ok().flatten()
}

pub fn choose_station_from_db(
    ctx: &Context,
    api: &WoxApi,
    filter: &StationFilter,
    current_id: &str,
    outside: bool,
) -> Option<Station> {
    let (where_sql, args) =
        build_filter_where("", filter, outside && !filter.is_empty(), Some(current_id));
    let count_sql = format!("SELECT COUNT(*) FROM stations {where_sql}");
    let count_res = api.db_query(
        ctx,
        DbQueryOption::new(CATALOG_DB, count_sql)
            .args(args.clone())
            .scope(DbScope::Cache),
    );
    if !count_res.success {
        return None;
    }
    let total = count_res
        .rows
        .first()
        .and_then(|r| r.first())
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if total <= 0 {
        return None;
    }
    let offset = (pseudo_random_usize(total as u64) as i64) % total;
    let mut pick_args = args;
    pick_args.push(json!(offset));
    let pick_sql = format!(
        "SELECT stationuuid, name, url_resolved, countrycode, country, language, tags, bitrate, favicon
         FROM stations {where_sql} ORDER BY rank ASC LIMIT 1 OFFSET ?"
    );
    let pick_res = api.db_query(
        ctx,
        DbQueryOption::new(CATALOG_DB, pick_sql)
            .args(pick_args)
            .scope(DbScope::Cache),
    );
    if !pick_res.success {
        return None;
    }
    pick_res.rows.first().map(|r| row_to_station(r))
}

fn fetch_stations_page(
    ctx: &Context,
    api: &WoxApi,
    limit: usize,
    offset: usize,
    timeout_ms: i32,
    max_bytes: i64,
) -> Result<Vec<Station>, String> {
    let url = format!(
        "{ENDPOINT}?hidebroken=true&limit={limit}&offset={offset}&order=clickcount&reverse=true"
    );
    let res = api.http_fetch(
        ctx,
        HttpFetchOption::new(url)
            .header("User-Agent", "Wox.Plugin.Radio/2.0.0")
            .timeout_ms(timeout_ms)
            .max_response_bytes(max_bytes),
    );
    if !res.success {
        return Err(if res.err_msg.is_empty() {
            "http fetch failed".to_string()
        } else {
            res.err_msg
        });
    }
    if res.status_code < 200 || res.status_code >= 300 {
        return Err(format!("Radio Browser returned HTTP {}", res.status_code));
    }
    parse_stations(&res.body)
}

fn station_insert_row(rank: usize, s: &Station) -> Vec<Value> {
    vec![
        json!(rank as i64),
        json!(s.stationuuid),
        json!(s.name),
        json!(s.name.to_ascii_lowercase()),
        json!(s.url_resolved),
        json!(s.countrycode),
        json!(s.country),
        json!(s.language),
        json!(normalize_list(&s.language)),
        json!(s.tags),
        json!(normalize_list(&s.tags)),
        json!(s.bitrate),
        json!(s.favicon),
    ]
}

fn insert_stations_into(
    ctx: &Context,
    api: &WoxApi,
    table: &str,
    rank_offset: usize,
    stations: &[Station],
) -> Result<(), String> {
    const CHUNK_SIZE: usize = 250;
    let sql = format!(
        "INSERT OR IGNORE INTO {table} (
            rank, stationuuid, name, name_lower, url_resolved,
            countrycode, country, language, languages_norm,
            tags, tags_norm, bitrate, favicon
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    );
    for (chunk_idx, chunk) in stations.chunks(CHUNK_SIZE).enumerate() {
        let base_rank = rank_offset + chunk_idx * CHUNK_SIZE;
        let rows_args: Vec<Vec<Value>> = chunk
            .iter()
            .enumerate()
            .map(|(i, s)| station_insert_row(base_rank + i, s))
            .collect();
        let res = api.db_exec(
            ctx,
            DbExecOption::batch(
                CATALOG_DB,
                vec![DbStatement::with_rows(sql.clone(), rows_args)],
            )
            .scope(DbScope::Cache),
        );
        if !res.success {
            return Err(res.err_msg);
        }
    }
    Ok(())
}

fn write_categories(ctx: &Context, api: &WoxApi, stations: &[Station]) -> Result<(), String> {
    let mut tags: HashMap<String, i64> = HashMap::new();
    let mut languages: HashMap<String, i64> = HashMap::new();
    let mut countries: HashMap<String, (String, i64)> = HashMap::new();

    for s in stations {
        let tag_set: HashSet<String> = split_labels(&s.tags).into_iter().collect();
        for t in tag_set {
            *tags.entry(t).or_insert(0) += 1;
        }
        let lang_set: HashSet<String> = split_labels(&s.language).into_iter().collect();
        for l in lang_set {
            *languages.entry(l).or_insert(0) += 1;
        }
        if !s.countrycode.is_empty() {
            let entry = countries.entry(s.countrycode.clone()).or_insert_with(|| {
                (
                    if s.country.is_empty() {
                        s.countrycode.clone()
                    } else {
                        s.country.clone()
                    },
                    0,
                )
            });
            entry.1 += 1;
        }
    }

    let mut rows_args: Vec<Vec<Value>> =
        Vec::with_capacity(tags.len() + languages.len() + countries.len());
    for (name, count) in tags {
        rows_args.push(vec![json!("tag"), json!(name), json!(name), json!(count)]);
    }
    for (name, count) in languages {
        rows_args.push(vec![
            json!("language"),
            json!(name),
            json!(name),
            json!(count),
        ]);
    }
    for (code, (name, count)) in countries {
        rows_args.push(vec![
            json!("country"),
            json!(code),
            json!(name),
            json!(count),
        ]);
    }

    let clear = api.db_exec(
        ctx,
        DbExecOption::new(CATALOG_DB, "DELETE FROM categories").scope(DbScope::Cache),
    );
    if !clear.success {
        return Err(clear.err_msg);
    }

    for chunk in rows_args.chunks(400) {
        let res = api.db_exec(
            ctx,
            DbExecOption::batch(
                CATALOG_DB,
                vec![DbStatement::with_rows(
                    "INSERT INTO categories (kind, value, name, stationcount) VALUES (?, ?, ?, ?)",
                    chunk.to_vec(),
                )],
            )
            .scope(DbScope::Cache),
        );
        if !res.success {
            return Err(res.err_msg);
        }
    }
    Ok(())
}

pub fn sync_quick(ctx: &Context, api: &WoxApi) -> Result<usize, String> {
    ensure_schema(ctx, api)?;
    let stations = fetch_stations_page(ctx, api, QUICK_LIMIT, 0, 15_000, 5_000_000)?;
    if stations.is_empty() {
        return Err("Radio Browser returned an empty directory".to_string());
    }
    let stmts = vec![DbStatement::new("DELETE FROM stations", vec![])];
    let res = api.db_exec(
        ctx,
        DbExecOption::batch(CATALOG_DB, stmts).scope(DbScope::Cache),
    );
    if !res.success {
        return Err(res.err_msg);
    }
    insert_stations_into(ctx, api, "stations", 0, &stations)?;
    write_categories(ctx, api, &stations)?;
    let meta_stmts = vec![
        DbStatement::new(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('stage', 'quick')",
            vec![],
        ),
        DbStatement::new(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('count', ?)",
            vec![json!(stations.len().to_string())],
        ),
    ];
    let meta_res = api.db_exec(
        ctx,
        DbExecOption::batch(CATALOG_DB, meta_stmts).scope(DbScope::Cache),
    );
    if !meta_res.success {
        return Err(meta_res.err_msg);
    }
    Ok(stations.len())
}

pub enum PageSyncOutcome {
    MorePages(usize),
    Completed(usize),
}

pub fn sync_page(ctx: &Context, api: &WoxApi, page: usize) -> Result<PageSyncOutcome, String> {
    ensure_schema(ctx, api)?;
    if page == 0 {
        let init_stmts = vec![
            DbStatement::new("DROP TABLE IF EXISTS stations_staging", vec![]),
            DbStatement::new(
                "CREATE TABLE stations_staging (
                    rank INTEGER NOT NULL,
                    stationuuid TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    name_lower TEXT NOT NULL,
                    url_resolved TEXT NOT NULL,
                    countrycode TEXT NOT NULL,
                    country TEXT NOT NULL,
                    language TEXT NOT NULL,
                    languages_norm TEXT NOT NULL,
                    tags TEXT NOT NULL,
                    tags_norm TEXT NOT NULL,
                    bitrate INTEGER NOT NULL,
                    favicon TEXT NOT NULL
                )",
                vec![],
            ),
        ];
        let res = api.db_exec(
            ctx,
            DbExecOption::batch(CATALOG_DB, init_stmts).scope(DbScope::Cache),
        );
        if !res.success {
            return Err(res.err_msg);
        }
    }

    let offset = page * PAGE_SIZE;
    let stations = fetch_stations_page(ctx, api, PAGE_SIZE, offset, 45_000, 15_000_000)?;
    let fetched = stations.len();
    if fetched > 0 {
        insert_stations_into(ctx, api, "stations_staging", offset, &stations)?;
    }

    if fetched == PAGE_SIZE && page + 1 < MAX_PAGES {
        return Ok(PageSyncOutcome::MorePages(page + 1));
    }

    let swap_stmts = vec![
        DbStatement::new("DELETE FROM stations", vec![]),
        DbStatement::new(
            "INSERT INTO stations SELECT * FROM stations_staging",
            vec![],
        ),
        DbStatement::new("DROP TABLE IF EXISTS stations_staging", vec![]),
        DbStatement::new(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('stage', 'full')",
            vec![],
        ),
        DbStatement::new(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('updated_at_ms', ?)",
            vec![json!(now_ms().to_string())],
        ),
    ];
    let swap_res = api.db_exec(
        ctx,
        DbExecOption::batch(CATALOG_DB, swap_stmts).scope(DbScope::Cache),
    );
    if !swap_res.success {
        return Err(swap_res.err_msg);
    }

    if let Err(err) = rebuild_categories_from_stations(ctx, api) {
        api.log(
            ctx,
            LogLevel::Error,
            format!("Radio categories rebuild failed: {err}"),
        );
    }
    let count = load_meta_and_categories(ctx, api)
        .map(|(m, _)| m.count as usize)
        .unwrap_or(offset + fetched);
    Ok(PageSyncOutcome::Completed(count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_stations_filters_invalid_and_normalizes() {
        let raw = r#"[
            {"stationuuid":"u1","name":"  Jazz FM ","url_resolved":"https://stream.example.com/jazz","countrycode":"gb","country":"United Kingdom","language":"english","tags":"jazz, smooth","bitrate":128,"favicon":""},
            {"stationuuid":"u1","name":"Dup","url_resolved":"https://dup.example.com"},
            {"stationuuid":"u2","name":"BadURL","url_resolved":"ftp://stream.example.com"},
            {"stationuuid":"","name":"NoID","url_resolved":"https://x.example.com"}
        ]"#;
        let parsed = parse_stations(raw).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "Jazz FM");
        assert_eq!(parsed[0].countrycode, "GB");
    }

    #[test]
    fn filter_and_choose_station_behave_like_node_version() {
        let stations = vec![
            Station {
                stationuuid: "1".into(),
                name: "Radio Jazz".into(),
                url_resolved: "https://a.example/1".into(),
                countrycode: "US".into(),
                language: "english".into(),
                tags: "jazz, lounge".into(),
                ..Default::default()
            },
            Station {
                stationuuid: "2".into(),
                name: "Berlin Rock".into(),
                url_resolved: "https://a.example/2".into(),
                countrycode: "DE".into(),
                language: "german".into(),
                tags: "rock".into(),
                ..Default::default()
            },
        ];
        let filter = StationFilter {
            genre: Some("jazz".into()),
            ..Default::default()
        };
        assert!(matches_filter(&stations[0], &filter));
        assert!(!matches_filter(&stations[1], &filter));
        assert!(matches_saved_station(&stations[0], &filter, "lounge"));
        assert!(!matches_saved_station(&stations[0], &filter, "rock"));

        let inside = choose_station(&stations, &filter, "2", false, 0).unwrap();
        assert_eq!(inside.stationuuid, "1");
        let outside = choose_station(&stations, &filter, "1", true, 0).unwrap();
        assert_eq!(outside.stationuuid, "2");
    }
}

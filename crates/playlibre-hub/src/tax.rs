//! Tax details creators give before cashing out, and the yearly totals
//! whoever runs the Hub files (1099-NEC or 1042-S).

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::failure::Failure;
use crate::{Db, now};

pub(crate) fn create_tables(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS tax_info (
            player_id   TEXT PRIMARY KEY,
            form        TEXT NOT NULL,
            details     TEXT NOT NULL,
            time        INTEGER NOT NULL
        );",
    )
    .map_err(|e| format!("could not set up the Hub's tax table: {e}"))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaxDetails {
    pub legal_name: String,
    pub country: String,
    pub address: String,
    pub tax_id: String,
    pub signed_name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaxForm {
    pub player_id: String,
    pub details: TaxDetails,
    pub time: i64,
    pub signature: String,
}

pub fn tax_message(f: &TaxForm) -> Vec<u8> {
    let d = &f.details;
    format!(
        "playlibre tax\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        f.player_id, d.legal_name, d.country, d.address, d.tax_id, d.signed_name, f.time
    )
    .into_bytes()
}

pub fn form_for(country: &str) -> &'static str {
    if country.trim().eq_ignore_ascii_case("US") { "W-9" } else { "W-8BEN" }
}

pub fn has_tax_info(db: &Connection, player_id: &str) -> bool {
    db.query_row("SELECT 1 FROM tax_info WHERE player_id = ?1", params![player_id], |_| Ok(()))
        .optional()
        .ok()
        .flatten()
        .is_some()
}

pub fn set(db: &Connection, player_id: &str, d: &TaxDetails) -> Result<(), String> {
    let clean = |t: &str, most: usize| t.trim().chars().take(most).collect::<String>();
    let d = TaxDetails {
        legal_name: clean(&d.legal_name, 200),
        country: clean(&d.country, 2).to_ascii_uppercase(),
        address: clean(&d.address, 500),
        tax_id: clean(&d.tax_id, 40),
        signed_name: clean(&d.signed_name, 200),
    };
    if d.legal_name.is_empty() || d.address.is_empty() || d.signed_name.is_empty() {
        return Err("give your legal name and address, and sign".into());
    }
    if d.country.len() != 2 || !d.country.chars().all(|c| c.is_ascii_alphabetic()) {
        return Err("give your country as a two-letter code".into());
    }
    let digits = d.tax_id.chars().filter(char::is_ascii_digit).count();
    if d.country == "US" && digits != 9 {
        return Err("a US tax id (SSN or EIN) has 9 digits".into());
    }
    let json = serde_json::to_string(&d).map_err(|e| e.to_string())?;
    db.execute(
        "INSERT INTO tax_info (player_id, form, details, time) VALUES (?1, ?2, seal(?3), ?4)
         ON CONFLICT(player_id) DO UPDATE SET form = ?2, details = seal(?3), time = ?4",
        params![player_id, form_for(&d.country), json, now()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn details(db: &Connection, player_id: &str) -> Option<(String, TaxDetails)> {
    db.query_row("SELECT form, unseal(details) FROM tax_info WHERE player_id = ?1", params![player_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })
    .optional()
    .ok()
    .flatten()
    .and_then(|(form, json)| Some((form, serde_json::from_str(&json).ok()?)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YearTotal {
    pub player_id: String,
    pub form: String,
    pub details: TaxDetails,
    pub cents: i64,
    pub payouts: i64,
}

pub fn year(db: &Connection, year: i32) -> Vec<YearTotal> {
    let start = days_from_civil(year, 1, 1) * 86_400;
    let end = days_from_civil(year + 1, 1, 1) * 86_400;
    let Ok(mut s) = db.prepare(
        "SELECT player_id, SUM(cents), COUNT(*) FROM payouts WHERE state = 'paid' AND done >= ?1 AND done < ?2
         GROUP BY player_id ORDER BY player_id",
    ) else {
        return Vec::new();
    };
    let rows: Vec<(String, i64, i64)> = s
        .query_map(params![start, end], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    rows.into_iter()
        .map(|(player_id, cents, payouts)| {
            let (form, details) = details(db, &player_id).unwrap_or_default();
            YearTotal { player_id, form, details, cents, payouts }
        })
        .collect()
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(crate) async fn give(State(db): State<Db>, Json(f): Json<TaxForm>) -> Result<StatusCode, Failure> {
    let db = db.lock().unwrap();
    crate::wallet::check(&db, &f.player_id, &tax_message(&f), &f.signature, f.time)?;
    set(&db, &f.player_id, &f.details).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_are_kept_and_totalled() {
        let db = crate::open_db(None).unwrap();
        let mut d = TaxDetails {
            legal_name: "Ann Smith".into(),
            country: "us".into(),
            address: "1 Road".into(),
            tax_id: "123".into(),
            signed_name: "Ann Smith".into(),
        };
        assert!(set(&db, "ann", &d).is_err());
        d.tax_id = "123-45-6789".into();
        set(&db, "ann", &d).unwrap();
        assert!(has_tax_info(&db, "ann"));
        let (form, kept) = details(&db, "ann").unwrap();
        assert_eq!(form, "W-9");
        assert_eq!(kept.country, "US");
        let raw: String = db.query_row("SELECT details FROM tax_info", [], |r| r.get(0)).unwrap();
        assert!(!raw.contains("6789"));
        let t = days_from_civil(2026, 6, 1) * 86_400;
        db.execute(
            "INSERT INTO payouts (player_id, credits, cents, details, state, note, asked, done) VALUES ('ann', 1000, 350, 'x', 'paid', '', ?1, ?1)",
            params![t],
        )
        .unwrap();
        let totals = year(&db, 2026);
        assert_eq!(totals.len(), 1);
        assert_eq!(totals[0].cents, 350);
        assert!(year(&db, 2025).is_empty());
        assert_eq!(days_from_civil(1970, 1, 1), 0);
    }
}

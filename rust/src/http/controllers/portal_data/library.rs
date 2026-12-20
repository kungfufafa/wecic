use std::collections::{HashMap, HashSet};

use super::*;
use crate::{
    extractors::thesis_repository as extractor, http::requests::PortalThesisSearchRequest,
};

pub(crate) async fn library(request: Request) -> Response {
    handle(&request, "Gagal memuat perpustakaan", async |context| {
        let read = context.read("library", Value::Null).await?;
        let repository = context.secondary("thesis_repository", Value::Null).await?;
        let index = repository.data.unwrap_or_default();
        let records = indexed(&index);
        let mut data = read.data.unwrap_or_default();
        let mut advisors = facet(&records.iter().collect::<Vec<_>>(), 2);
        advisors.truncate(5);
        data["repository"] = json!({
            "status": repository.meta["status"], "synced_at": repository.meta["synced_at"],
            "total":index["total"].as_i64(),"record_count":record_count(&index),"complete":index["complete"] == true,
            "first_record_key": index["first_record_key"].as_str(),
            "latest_academic_year": rows(&index["records"]).iter().filter_map(|record| record["academic_year"].as_str()).max(),
            "programs":facet(&records.iter().collect::<Vec<_>>(), 0),"top_advisors":advisors,
            "top_keywords":keywords(rows(&index["records"])),
        });
        Ok(success("Library retrieved successfully", json!({"data":data}), read.meta))
    }).await
}

pub(crate) async fn thesis_repository(request: Request) -> Response {
    let args: PortalThesisSearchRequest = match validate_query(&request, &[]) {
        Ok(args) => args,
        Err(response) => return *response,
    };
    handle(&request, "Gagal memuat repositori skripsi", async |context| {
        if context.fresh && !context.access.is_offline() {
            context.portal.repository.invalidate(&context.access, &["thesis_repository"]).await?;
        }
        let read = context.secondary("thesis_repository", Value::Null).await?;
        let mut meta = read.meta;
        let mut partial = false;
        let index = if let Some(index) = read.data.filter(|data| data["records"].is_array()) {
            index
        } else {
            if context.access.is_offline() { return Err(SnapshotError::Offline); }
            let connection = context.portal.sessions.connection(&context.token).await?.ok_or(PortalError::SessionExpired)?;
            let (_, url) = context.portal.client.endpoint("student_repository")?;
            let html = connection.get(url).await?.text().await.map_err(|_| PortalError::InvalidResponse)?;
            let config = laravel::config();
            let page = extractor::extract(&html, 1, &config.section::<PortalConfig>().base_url)?;
            partial = true;
            meta["data_origin"] = json!("upstream");
            json!({"records":page["records"],"total":page["paging"]["total"],"complete":page["paging"]["has_next"] != true,"pages_loaded":1})
        };
        meta["index"] = json!({"partial":partial,"total":index["total"].as_i64(),"record_count":record_count(&index),
            "complete":index["complete"] == true,"pages_loaded":index["pages_loaded"].as_i64()});
        let records = indexed(&index);
        let (mode, items, message) = if let Some(title) = args.similar_to.as_deref().map(str::trim).filter(|title| !title.is_empty()) {
            let items = similar(&records, title);
            meta["total"] = json!(items.len());
            ("similar", items, "Similar theses retrieved successfully")
        } else {
            let (items, search_meta) = search(records, args);
            meta.as_object_mut().unwrap().extend(search_meta);
            ("search", items, "Thesis repository retrieved successfully")
        };
        Ok(success(message, json!({"data":{"mode":mode,"items":items}}), meta))
    }).await
}

fn normalize(value: &str) -> String {
    html_escape::decode_html_entities(value)
        .to_lowercase()
        .chars()
        .map(|ch| match ch {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            ch if ch.is_ascii_alphanumeric() => ch,
            _ => ' ',
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn advisor_key(value: &str) -> String {
    let head = normalize(value.split(',').next().unwrap_or_default());
    let stripped = head
        .split_whitespace()
        .skip_while(|word| matches!(*word, "dr" | "drs" | "dra" | "prof" | "ir" | "h" | "hj"))
        .collect::<Vec<_>>()
        .join(" ");
    if stripped.is_empty() { head } else { stripped }
}

struct Record<'a> {
    position: usize,
    data: &'a Value,
    title: String,
    program: String,
    advisors: Vec<(&'a str, String)>,
    score: usize,
}

impl Record<'_> {
    fn present(&self, score: Option<usize>) -> Value {
        let mut data = self.data.clone();
        data["program_key"] = json!(self.program);
        data["advisors"] = json!(
            self.advisors
                .iter()
                .map(|(name, key)| json!({"name":name,"key":key}))
                .collect::<Vec<_>>()
        );
        data["score"] = json!(score);
        data
    }

    fn year(&self) -> Option<&str> {
        self.data["academic_year"].as_str()
    }
}

fn record_count(index: &Value) -> usize {
    rows(&index["records"])
        .iter()
        .filter(|record| record.is_object())
        .count()
}

fn indexed(index: &Value) -> Vec<Record<'_>> {
    rows(&index["records"])
        .iter()
        .enumerate()
        .filter_map(|(position, data)| {
            let title = normalize(data["title"].as_str()?);
            let advisors = ["advisor_1", "advisor_2"]
                .into_iter()
                .filter_map(|field| data[field].as_str())
                .filter(|value| !value.trim().is_empty())
                .map(|name| (name, advisor_key(name)))
                .collect();
            Some(Record {
                position,
                data,
                title,
                program: normalize(data["program"].as_str().unwrap_or_default()),
                advisors,
                score: 0,
            })
        })
        .collect()
}

fn search(
    mut records: Vec<Record<'_>>,
    args: PortalThesisSearchRequest,
) -> (Vec<Value>, serde_json::Map<String, Value>) {
    let normalized = normalize(args.q.as_deref().unwrap_or_default());
    let mut seen = HashSet::new();
    let tokens: Vec<_> = normalized
        .split_whitespace()
        .filter(|word| seen.insert(*word))
        .collect();
    let phrase = tokens.join(" ");
    records.retain_mut(|record| {
        if tokens.is_empty() {
            return true;
        }
        let advisors = normalize(
            &record
                .advisors
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(" "),
        );
        let author = normalize(&format!(
            "{} {}",
            record.data["author"].as_str().unwrap_or_default(),
            record.data["nim"].as_str().unwrap_or_default()
        ));
        for token in &tokens {
            let score = usize::from(record.title.contains(token)) * 3
                + usize::from(advisors.contains(token)) * 2
                + usize::from(author.contains(token));
            if score == 0 {
                return false;
            }
            record.score += score;
        }
        if tokens.len() > 1 && record.title.contains(&phrase) {
            record.score += tokens.len() * 3;
        }
        true
    });
    let prodi = args
        .prodi
        .as_deref()
        .map(normalize)
        .filter(|key| !key.is_empty());
    let ta = args.ta.as_deref().filter(|year| !year.is_empty());
    let advisor = args
        .pembimbing
        .as_deref()
        .map(advisor_key)
        .filter(|key| !key.is_empty());
    let matches = |record: &Record<'_>, skip| {
        (skip == 0 || prodi.as_ref().is_none_or(|key| record.program == *key))
            && (skip == 1 || ta.is_none_or(|year| record.year() == Some(year)))
            && (skip == 2
                || advisor
                    .as_ref()
                    .is_none_or(|key| record.advisors.iter().any(|(_, advisor)| advisor == key)))
    };
    let facets: Vec<_> = (0..3)
        .map(|i| {
            facet(
                &records
                    .iter()
                    .filter(|record| matches(record, i))
                    .collect::<Vec<_>>(),
                i,
            )
        })
        .collect();
    records.retain(|record| matches(record, 3));
    let sort = args.sort.as_deref().unwrap_or(if tokens.is_empty() {
        "terbaru"
    } else {
        "relevansi"
    });
    records.sort_by(|a, b| {
        let newest = || b.year().cmp(&a.year()).then(a.position.cmp(&b.position));
        match sort {
            "judul" => a.title.cmp(&b.title).then(a.position.cmp(&b.position)),
            "relevansi" => b.score.cmp(&a.score).then_with(newest),
            _ => newest(),
        }
    });
    let per_page = args.per_page.unwrap_or(20) as usize;
    let page = args.page.unwrap_or(1) as usize;
    let total = records.len();
    let last_page = total.div_ceil(per_page).max(1);
    let items = records
        .iter()
        .skip((page - 1) * per_page)
        .take(per_page)
        .map(|record| record.present(Some(record.score)))
        .collect();
    let meta = json!({
        "total":total,"page":page,"per_page":per_page,"last_page":last_page,"has_more":page < last_page,
        "sort":sort,"query":if tokens.is_empty() {None} else {args.q.as_deref()},"tokens":tokens,
        "filters":{"prodi":prodi.and(args.prodi),"ta":ta,"pembimbing":advisor.and(args.pembimbing)},
        "facets":{"prodi":facets[0],"ta":facets[1],"pembimbing":facets[2]},
    });
    (items, meta.as_object().unwrap().clone())
}

fn facet(records: &[&Record<'_>], dimension: usize) -> Vec<Value> {
    let mut counts = HashMap::<&str, (&str, usize)>::new();
    for record in records {
        let mut add = |key, label| {
            counts.entry(key).or_insert((label, 0)).1 += 1;
        };
        match dimension {
            0 if !record.program.is_empty() => add(
                &record.program,
                record.data["program"].as_str().unwrap_or_default(),
            ),
            1 => {
                if let Some(year) = record.year() {
                    add(year, year);
                }
            }
            2 => {
                let mut seen = HashSet::new();
                for (name, key) in &record.advisors {
                    if seen.insert(key) {
                        add(key, name.trim());
                    }
                }
            }
            _ => {}
        }
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by(|(a, (al, ac)), (b, (bl, bc))| {
        if dimension == 1 {
            b.cmp(a)
        } else {
            bc.cmp(ac).then(al.cmp(bl)).then(a.cmp(b))
        }
    });
    if dimension == 2 {
        counts.truncate(60);
    }
    counts
        .into_iter()
        .map(|(key, (label, count))| json!({"value":label,"key":key,"count":count}))
        .collect()
}

fn content_words(normalized: &str) -> impl Iterator<Item = &str> {
    const STOPWORDS: &str = "a ada adalah akan an and antara atas atau bagi dalam dan dari dengan di for guna in ini itu kasus ke kepada menggunakan metode of oleh on pada para sebagai secara serta studi tentang terhadap the to untuk using with yang";
    normalized.split_whitespace().filter(|word| {
        !STOPWORDS
            .split_whitespace()
            .any(|stopword| stopword == *word)
    })
}

fn keywords(records: &[Value]) -> Vec<Value> {
    let mut ordered = Vec::<(String, usize)>::new();
    let mut positions = HashMap::new();
    for title in records.iter().filter_map(|record| record["title"].as_str()) {
        let normalized = normalize(title);
        let mut seen = HashSet::new();
        for word in content_words(&normalized).filter(|word| {
            word.len() >= 4 && !word.bytes().all(|byte| byte.is_ascii_digit()) && seen.insert(*word)
        }) {
            let position = *positions.entry(word.to_owned()).or_insert_with(|| {
                ordered.push((word.to_owned(), 0));
                ordered.len() - 1
            });
            ordered[position].1 += 1;
        }
    }
    ordered.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    ordered
        .into_iter()
        .take(8)
        .map(|(word, count)| json!({"word":word,"count":count}))
        .collect()
}

fn similar(records: &[Record<'_>], title: &str) -> Vec<Value> {
    fn jaccard<T: Eq + std::hash::Hash>(left: &HashSet<T>, right: &HashSet<T>) -> f64 {
        if left.is_empty() || right.is_empty() {
            return 0.0;
        }
        let common = left.intersection(right).count();
        common as f64 / (left.len() + right.len() - common) as f64
    }
    let title = normalize(title);
    let words: HashSet<_> = content_words(&title).collect();
    let padded = format!(" {title} ");
    let trigrams: HashSet<_> = padded.as_bytes().windows(3).collect();
    let mut scored: Vec<_> = records
        .iter()
        .filter_map(|record| {
            let candidate: HashSet<_> = content_words(&record.title).collect();
            let padded = format!(" {} ", record.title);
            let candidate_trigrams = padded.as_bytes().windows(3).collect();
            let similarity =
                ((jaccard(&words, &candidate) + jaccard(&trigrams, &candidate_trigrams)) * 5000.0)
                    .round()
                    / 10000.0;
            (similarity > 0.0).then_some((record, similarity))
        })
        .collect();
    scored.sort_by(|(a, x), (b, y)| {
        y.total_cmp(x)
            .then(a.data["no"].as_i64().cmp(&b.data["no"].as_i64()))
    });
    scored
        .into_iter()
        .take(5)
        .map(|(record, similarity)| {
            let mut data = record.present(None);
            data["similarity"] = json!(similarity);
            data["similarity_percent"] = json!((similarity * 100.0).round() as u32);
            data
        })
        .collect()
}

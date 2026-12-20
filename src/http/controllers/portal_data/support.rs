use std::collections::BTreeMap;

use super::*;
use crate::http::requests::{PortalFileDownloadRequest, PortalParameterValidationRequest};
use laravel::http::header;

pub(crate) async fn validate_parameters(request: Request) -> Response {
    let params = match validate_query::<PortalParameterValidationRequest>(&request, &[]) {
        Ok(params) => params,
        Err(response) => return *response,
    };
    public_response(
        "Parameters are valid",
        json!({
            "validation_result":{"valid":true,
                "validated_params":{"id":params.id.to_string(),"dosen_id":params.dosen_id.to_string(),"course_id":params.course_id.to_string()},
                "suggested_api_url":format!("/api/class/{}?dosen_id={}&course_id={}",params.id,params.dosen_id,params.course_id)},
            "debug_info":{"next_steps":["1. Login via POST /api/auth/login","2. Gunakan parameter tervalidasi untuk request scraping"]},
        }),
        Value::Null,
    )
}

pub(crate) async fn parameter_help() -> Response {
    let examples: Vec<_> = [(2265,5240,8810),(3142,1863,8861)].into_iter().enumerate()
        .map(|(i,(id,lecturer,course))| json!({
            "source":format!("CIC Portal URL {}",i+1),
            "portal_url":format!("/portal/sipandai/?mod=sipandai&act=download&id={id}&dosen_id={lecturer}&course_id={course}"),
            "api_url":format!("/api/class/{id}?dosen_id={lecturer}&course_id={course}"),
            "parameters":{"id":id,"dosen_id":lecturer,"course_id":course},
        })).collect();
    public_response(
        "Parameter help retrieved successfully",
        json!({"parameter_guide":{
            "mapping_explanation":[format!("Portal URL: {}",examples[0]["portal_url"].as_str().unwrap()),
                "API Mapping: /api/class/{id}?dosen_id={dosen_id}&course_id={course_id}",
                "Important: gunakan nama parameter yang sama seperti URL portal sumber."],
            "validation_rules":{
                "id":{"parameter_name":"id","format":"positive integer (at most 10 digits)","range":"1 or greater","description":"Class identifier from CIC portal","example":2265},
                "dosen_id":{"parameter_name":"dosen_id (lecturer_id)","format":"positive integer","range":"1 or greater","description":"Lecturer identifier from CIC portal","example":5240},
                "course_id":{"parameter_name":"course_id","format":"positive integer (at most 10 digits)","range":"1 or greater","description":"Course identifier from CIC portal","example":8810},
            },
            "real_examples":examples,
            "common_mistakes":[
                {"mistake":"Wrong parameter mapping","wrong_url":"?id=8810&dosen_id=5240&course_id=2265","problem":"Using course_id value as id parameter","correct_url":"?id=2265&dosen_id=5240&course_id=8810","explanation":"id parameter should use the same id value from the portal URL, not course_id"},
                {"mistake":"Non-numeric identifier","wrong_url":"?id=SI-EN-1&dosen_id=5240&course_id=SIE053004","problem":"Using the class name or course code instead of the numeric portal identifiers","correct_url":"?id=2265&dosen_id=5240&course_id=8810","explanation":"id, dosen_id and course_id are the positive integers in the portal act=download URL"},
            ],
            "url_examples":[
                {"method":"curl","command":"curl \"http://localhost:8000/api/class/2265?dosen_id=5240&course_id=8810\""},
                {"method":"parameter_help","command":"curl \"http://localhost:8000/api/support/parameter-help\""},
                {"method":"validate_parameters","command":"curl \"http://localhost:8000/api/support/validate-parameters?id=2265&dosen_id=5240&course_id=8810\""},
            ],
        }}),
        Value::Null,
    )
}

pub(crate) async fn endpoint_metadata(request: Request) -> Response {
    let input = query(&request);
    let config = laravel::config();
    let endpoints = &config.section::<PortalConfig>().endpoints;
    let describe = |entry: &crate::config::portal::PortalEndpointConfig, template| {
        let mut data = json!({"method":entry.method,"url":entry.url,"description":entry.description,
            "category":entry.category,"priority":entry.priority,"requires_session":entry.requires_session,
            "required_params":entry.required_params});
        if template {
            let mut pairs = entry.default_query.clone();
            for name in &entry.required_params {
                if pairs.get(name).is_none_or(String::is_empty) {
                    pairs.insert(name.clone(), format!("{{{name}}}"));
                }
            }
            if let Ok(mut url) = reqwest::Url::parse(&entry.url) {
                if !pairs.is_empty() {
                    url.set_query(None);
                    url.query_pairs_mut().extend_pairs(pairs);
                }
                data["url"] = json!(url.to_string().replace("%7B", "{").replace("%7D", "}"));
            }
        } else {
            data["default_query"] = json!(entry.default_query);
        }
        data
    };
    if let Some(key) = input
        .get("key")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())
    {
        let Some(entry) = endpoints.get(key) else {
            let mut body = error_envelope("Endpoint key tidak dikenal.", false);
            body["meta"]
                .as_object_mut()
                .unwrap()
                .remove("campus_session_valid");
            body["meta"]["available_keys"] = json!(endpoints.keys().collect::<Vec<_>>());
            return Response::new(Json(body)).with_status(404);
        };
        return public_response(
            &format!("Endpoint metadata for {key}"),
            json!({"data":describe(entry,true)}),
            json!({"grouped":false}),
        );
    }
    let grouped = input
        .get("grouped")
        .and_then(Value::as_str)
        .is_none_or(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "1" | "true" | "on" | "yes"
            )
        });
    let data = if grouped {
        let mut groups = BTreeMap::<&str, BTreeMap<&str, Value>>::new();
        for (key, entry) in endpoints {
            groups
                .entry(&entry.category)
                .or_default()
                .insert(key, describe(entry, false));
        }
        json!(groups)
    } else {
        Value::Object(
            endpoints
                .iter()
                .map(|(key, entry)| (key.clone(), describe(entry, false)))
                .collect(),
        )
    };
    public_response(
        if grouped {
            "Grouped portal endpoints"
        } else {
            "Portal endpoints list"
        },
        json!({"data":data}),
        json!({"grouped":grouped,"total_endpoints":endpoints.len()}),
    )
}

fn public_response(message: &str, mut payload: Value, meta: Value) -> Response {
    let mut body = error_envelope(message, false);
    body["status"] = json!("success");
    let fields = body.as_object_mut().unwrap();
    if let Some(meta) = meta.as_object() {
        let fields = fields["meta"].as_object_mut().unwrap();
        fields.remove("campus_session_valid");
        fields.extend(meta.clone());
    } else {
        fields.remove("meta");
    }
    fields.append(payload.as_object_mut().unwrap());
    Response::new(Json(body))
}

pub(crate) async fn support_download(request: Request) -> Response {
    handle(&request, "Unduhan gagal", async |context| {
        let guard = context.portal.client.guard();
        let input = query(&request);
        let validation = RequestContext {
            method: request.method().clone(), query:input.clone(), has_campus_session_token:true,
            portal_guard:Some(guard), ..Default::default()
        };
        let form = match PortalFileDownloadRequest::validate_input(input, &Uploads::new(), &validation) {
            Ok(form) => form,
            Err(errors) => return Ok(Response::new(Json(PortalFileDownloadRequest::error_body(&errors,&validation))).with_status(errors.status())),
        };
        let connection = context.portal.sessions.connection(&context.token).await?.ok_or(PortalError::SessionExpired)?;
        let mut response = connection.get_campus_file(&form.path).await?;
        if matches!(response.status().as_u16(),403 | 404 | 410) {
            return Ok(error("File tidak ditemukan di portal kampus. Mungkin sudah dihapus atau dipindahkan dosen.",404,true));
        }
        if !response.status().is_success() {
            return Ok(error("Unduhan gagal. Coba lagi beberapa saat.",500,false));
        }
        let limit = laravel::config().section::<PortalConfig>().scraping.download_max_bytes;
        let too_large = || error("File terlalu besar untuk diunduh lewat WeCIC. Buka langsung di portal kampus.",422,true);
        if limit > 0 && response.content_length().is_some_and(|length| length > limit) {
            return Ok(too_large());
        }
        let mime = response.headers().get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()).unwrap_or("application/octet-stream").to_owned();
        let filename = form.name.or_else(|| response.url().path_segments()?.next_back().map(str::to_owned))
            .filter(|name| !name.is_empty()).unwrap_or_else(|| "berkas".to_owned());
        let filename: String = filename.chars().map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch,'_' | '-' | '.') { ch } else { '-' }
        }).collect();
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| PortalError::Connection)? {
            if limit > 0 && (body.len() as u64).saturating_add(chunk.len() as u64) > limit {
                return Ok(too_large());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Response::new(body)
            .with_header(header::CONTENT_TYPE, mime)
            .with_header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{filename}\""))
            .with_header(header::CACHE_CONTROL, "private, no-store")
            .with_header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .with_header("x-accel-buffering","no"))
    }).await
}

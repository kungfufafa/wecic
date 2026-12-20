use super::*;
use crate::http::requests::{
    ClassDetailRequest, SipandaiFlowRequest, SipandaiMeetingDetailRequest,
};

pub(crate) async fn sipandai_flow(request: Request) -> Response {
    let form: SipandaiFlowRequest = match validate_query(&request, &[]) {
        Ok(form) => form,
        Err(response) => return *response,
    };
    handle(
        &request,
        "Gagal menjalankan alur SIPANDAI",
        async |context| {
            let dosen = match form.dosen_id {
                Some(dosen) => json!(dosen),
                None => match class_params(&context, form.id).await? {
                    Some(params) => params["dosen_id"].clone(),
                    None => {
                        return Ok(error(
                            "Kelas tidak ditemukan di daftar kelas kamu.",
                            404,
                            true,
                        ));
                    }
                },
            };
            let params = json!({"id":form.id,"course_id":form.course_id,"dosen_id":dosen});
            let mut course = context
                .read("class_detail", params)
                .await?
                .data
                .unwrap_or_default();
            let courses = form.courses_id.unwrap_or(form.course_id);
            let mut meeting = match form.meeting_id {
                Some(id) => context
                    .read(
                        "meeting_detail",
                        json!({"meeting_id":id,"courses_id":courses}),
                    )
                    .await?
                    .data
                    .unwrap_or_default(),
                None => Value::Null,
            };
            strip_write_links(&mut course);
            strip_write_links(&mut meeting);
            let id = form.id.to_string();
            let course_id = form.course_id.to_string();
            let courses = courses.to_string();
            let meeting_id = form.meeting_id.unwrap_or(form.id).to_string();
            let pertemuan = form.pertemuan.to_string();
            let mut links = serde_json::Map::new();
            let mut add = |name: &str, params: &[(&str, &str)]| {
                if let Ok((_, url)) = context.portal.client.endpoint_with_params(name, params) {
                    links.insert(
                        if name == "qr_attendance_page" {
                            "qr_attendance"
                        } else {
                            name
                        }
                        .to_owned(),
                        json!(url.as_str()),
                    );
                }
            };
            if let Some(dosen) = form.dosen_id {
                add(
                    "course_materials",
                    &[
                        ("id", &id),
                        ("dosen_id", &dosen.to_string()),
                        ("course_id", &course_id),
                    ],
                );
            }
            add(
                "discussion",
                &[("id", &meeting_id), ("courses_id", &courses)],
            );
            add(
                "assignment_form",
                &[
                    ("id", &id),
                    ("courses_id", &courses),
                    ("pertemuan", &pertemuan),
                ],
            );
            add(
                "qr_attendance_page",
                &[("id", &meeting_id), ("course_id", &course_id)],
            );
            Ok(success(
                "SIPANDAI flow data retrieved successfully",
                json!({"data":{"course_detail":course,"meeting_detail":meeting,"links":links}}),
                Value::Null,
            ))
        },
    )
    .await
}

macro_rules! dataset_endpoint {
    ($handler:ident, $dataset:literal, $message:literal, $failure:literal, |$data:ident, $meta:ident| $payload:expr) => {
        pub(crate) async fn $handler(request: Request) -> Response {
            handle(&request, $failure, async |context| {
                let read = context.read($dataset, Value::Null).await?;
                let mut $data = read.data.unwrap_or_default();
                let mut $meta = read.meta;
                let payload = $payload;
                let _ = &mut $data;
                Ok(success($message, payload, $meta))
            })
            .await
        }
    };
}

dataset_endpoint!(
    profile,
    "profile",
    "Profile data retrieved successfully",
    "Gagal memuat profil",
    |data, meta| {
        let _ = &mut meta;
        json!({"user_info": empty_array(&data["user_info"]), "profile": data})
    }
);
dataset_endpoint!(
    classes,
    "lms_classes",
    "Classes data retrieved successfully",
    "Gagal memuat daftar kelas",
    |data, meta| {
        let _ = &mut meta;
        json!({"user_info": empty_array(&data["student_info"]), "classes": empty_array(&data["classes"])})
    }
);
dataset_endpoint!(
    schedule,
    "schedule",
    "Student course data retrieved successfully",
    "Gagal memuat jadwal kuliah",
    |data, meta| {
        meta["data_source"] = json!("student_course");
        json!({"user_info": empty_array(&data["student_info"]), "classes": empty_array(&data["classes"]), "semester_info": empty_array(&data["semester_info"])})
    }
);
dataset_endpoint!(
    merged_classes,
    "classes",
    "Merged classes data retrieved successfully",
    "Gagal memuat daftar kelas",
    |data, meta| {
        meta["data_source"] = json!("merged");
        json!({"user_info": empty_array(&data["student_info"]), "classes": empty_array(&data["classes"]), "semester_info": empty_array(&data["semester_info"]), "data_sources": empty_array(&data["data_sources"])})
    }
);
dataset_endpoint!(
    payments,
    "payments",
    "Payment history retrieved successfully",
    "Gagal memuat riwayat pembayaran",
    |data, meta| {
        let _ = &mut meta;
        json!({"data": data})
    }
);
dataset_endpoint!(
    portal_context,
    "portal_context",
    "Portal context retrieved successfully",
    "Gagal memuat konteks portal",
    |data, meta| {
        let _ = &mut meta;
        json!({"data": data})
    }
);
dataset_endpoint!(
    skkm,
    "skkm",
    "SKKM data retrieved successfully",
    "Gagal memuat data SKKM",
    |data, meta| {
        let _ = &mut meta;
        strip_write_links(&mut data);
        json!({"data": data})
    }
);
dataset_endpoint!(
    advising,
    "advising",
    "Advising data retrieved successfully",
    "Gagal memuat data perwalian",
    |data, meta| {
        let _ = &mut meta;
        strip_write_links(&mut data);
        json!({"data": data})
    }
);

fn params_in(data: &Value, id: i64) -> Option<Value> {
    let id_string = id.to_string();
    data["classes"].as_array()?.iter().find_map(|class| {
        let params = &class["join_link"]["params"];
        ((params["id"].as_i64() == Some(id) || params["id"].as_str() == Some(&id_string))
            && !params["dosen_id"].is_null()
            && !params["course_id"].is_null())
        .then(|| params.clone())
    })
}

pub(super) async fn class_params(
    context: &Context,
    id: i64,
) -> Result<Option<Value>, SnapshotError> {
    let mut stored = None;
    for dataset in ["lms_classes", "classes"] {
        let read = context.peek(dataset, Value::Null).await?;
        if let Some(params) = read.data.as_ref().and_then(|data| params_in(data, id)) {
            if context.access.is_offline() || (!context.fresh && read.meta["status"] == "synced") {
                return Ok(Some(params));
            }
            stored.get_or_insert(params);
        }
    }
    match context
        .portal
        .repository
        .read(
            &context.access,
            &DatasetKey::unparameterized("lms_classes"),
            true,
        )
        .await
    {
        Ok(read) => Ok(read
            .data
            .as_ref()
            .and_then(|data| params_in(data, id))
            .or(stored)),
        Err(
            error @ (SnapshotError::Offline | SnapshotError::Portal(PortalError::SessionExpired)),
        ) => Err(error),
        Err(_) => Ok(stored),
    }
}

pub(crate) async fn class_detail(request: Request) -> Response {
    let form = match validate_query::<ClassDetailRequest>(&request, &["id"]) {
        Ok(form) => form,
        Err(response) => return *response,
    };
    handle(&request, "Gagal memuat detail kelas", async |context| {
        let params = match (form.dosen_id, form.course_id) {
            (Some(dosen_id), Some(course_id)) => {
                json!({"id": form.id, "dosen_id": dosen_id, "course_id": course_id})
            }
            _ => match class_params(&context, form.id).await? {
                Some(params) => params,
                None => {
                    return Ok(error(
                        "Kelas tidak ditemukan di daftar kelas kamu.",
                        404,
                        true,
                    ));
                }
            },
        };
        let mut read = context.read("class_detail", params.clone()).await?;
        let mut data = read.data.unwrap_or_default();
        if data["found"] == false {
            return Ok(error(
                "Kelas tidak ditemukan. Periksa kembali link yang kamu buka.",
                404,
                true,
            ));
        }
        strip_write_links(&mut data);
        read.meta["id"] = json!(form.id.to_string());
        read.meta["parameters"] = params;
        Ok(success(
            "Class detail retrieved successfully",
            json!({"class_detail": data}),
            read.meta,
        ))
    })
    .await
}

pub(crate) async fn meeting_detail(request: Request) -> Response {
    let form = match validate_query::<SipandaiMeetingDetailRequest>(&request, &["meeting_id"]) {
        Ok(form) => form,
        Err(response) => return *response,
    };
    handle(&request, "Gagal memuat detail pertemuan", async |context| {
        let params = json!({"meeting_id": form.meeting_id, "courses_id": form.courses_id});
        let mut read = context.read("meeting_detail", params).await?;
        let mut data = read.data.unwrap_or_default();
        if data["found"] == false {
            return Ok(error(
                "Pertemuan tidak ditemukan. Periksa kembali link yang kamu buka.",
                404,
                true,
            ));
        }
        strip_write_links(&mut data);
        read.meta["meeting_id"] = json!(form.meeting_id);
        read.meta["courses_id"] = json!(form.courses_id);
        Ok(success(
            "Meeting detail retrieved successfully",
            json!({"class_detail": data}),
            read.meta,
        ))
    })
    .await
}

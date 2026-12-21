use laravel::http::Request;
use laravel::view::{View, view};

use crate::http::handlers::web_portal::view_context;

pub(crate) async fn password(request: Request) -> laravel::Result<View> {
    Ok(view("auth.password", view_context(&request)?))
}

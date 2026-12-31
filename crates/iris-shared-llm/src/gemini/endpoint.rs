use http::header::{HeaderName, HeaderValue, InvalidHeaderValue};

#[cfg(test)]
mod tests;

pub const API_KEY_HEADER: HeaderName = HeaderName::from_static("x-goog-api-key");

const GLOBAL_BASE_URL: &str = "https://aiplatform.googleapis.com/";
const MULTI_REGIONS: [&str; 2] = ["us", "eu"];

pub fn vertex_base_url(location: &str) -> String {
    if location == "global" {
        GLOBAL_BASE_URL.to_owned()
    } else if MULTI_REGIONS.contains(&location) {
        format!("https://aiplatform.{location}.rep.googleapis.com/")
    } else {
        format!("https://{location}-aiplatform.googleapis.com/")
    }
}

pub fn api_key_value(key: &str) -> Result<HeaderValue, InvalidHeaderValue> {
    let mut value = HeaderValue::from_str(key)?;
    value.set_sensitive(true);
    Ok(value)
}

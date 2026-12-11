use utoipa::{
    Modify, OpenApi,
    openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme},
};

// The description links `repository` from Cargo.toml, so a modified version
// must point it at its own source (AGPL section 13).
#[derive(OpenApi)]
#[openapi(
    info(
        title = "ZeitZeit",
        description = concat!(
            "Self-hosted personal time tracker. Licensed under ",
            env!("CARGO_PKG_LICENSE"),
            ". Source code: ",
            env!("CARGO_PKG_REPOSITORY"),
        ),
    ),
    modifiers(&BearerAuth),
)]
pub struct ApiDoc;

struct BearerAuth;

impl Modify for BearerAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
        );
    }
}

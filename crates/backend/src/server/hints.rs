/// What to do next, for each error code. `docs/API.md` has the same in its table.
pub(crate) fn hint(code: &str) -> &'static str {
    match code {
        "invalid_request" => "Correct the field which the message names, then send the request again.",
        "invalid_json" => "Send a JSON body with only the documented fields, and Content-Type: application/json.",
        "invalid_query" => "Use only the documented query parameters: filter, limit and cursor.",
        "invalid_filter" => "Correct the filter where the message says. Steps are joined with ->.",
        "invalid_provider_request" => "Change the request: the service behind it cannot take it like this.",
        "invalid_live_grant" => "Ask for a new live link with POST /v1/sessions/{id}/live.",
        "unauthenticated" => "Renew the access token once and repeat the request. If that fails too, sign in again.",
        "accounts_rejected" => "Sign in again with Silicon Accounts.",
        "forbidden" => "Ask the owner, or use an account which may do this.",
        "not_found" => "Check the ID. It never existed, is gone, or belongs to somebody who has not shared it.",
        "route_not_found" => "Check the address. GET /v1/openapi.json lists every operation.",
        "method_not_allowed" => "Check the HTTP method. GET /v1/openapi.json lists every operation.",
        "profile_busy" => "Wait until the session in details.session_id has ended, or use another profile.",
        "profile_retired" => "Create a new profile. A retired one does not come back.",
        "session_not_active" => "Start a new session.",
        "invalid_state" => "Read it again: details.status names its state, and this is not possible in it.",
        "request_in_progress" => "Wait for Retry-After, then repeat the same request with the same key.",
        "idempotency_key_reused" => "Send a new Idempotency-Key for each thing you create.",
        "accounts_token_already_submitted" => "Sign in again. Each of these credentials works once.",
        "login_busy" | "provider_rate_limited" => "Wait for Retry-After or a few seconds, then repeat the request.",
        "provider_unsupported" | "identity_capability_unavailable" => "Leave this option out.",
        "search_unavailable" => "Search and fetch are switched off on this server. GET /v1/services lists what is on.",
        "archive_unavailable" => "Ask for the recording again in a few minutes.",
        "session_stopping" => "Wait for Retry-After, then read the session again.",
        "practice_copy" => "Use the real Browser for this.",
        "accounts_unavailable" | "accounts_contract" => {
            "Silicon Accounts could not answer. Your sign-in may be fine: wait a few seconds, then repeat the request."
        }
        "busy" | "provider_queue_full" => "Wait for Retry-After, then repeat the request.",
        "provider_failure" | "provider_unavailable" | "browser_contract" => {
            "Wait a few seconds, then repeat the request. A POST which creates something needs its Idempotency-Key."
        }
        _ => "Try again in a moment. If it happens again, report it with the request_id.",
    }
}

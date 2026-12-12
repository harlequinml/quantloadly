# Apple protocol profile

The daemon embeds a default JSON profile. `profile.status` reports that profile. There is a library verifier for signed updates, with a 64 KiB limit, an Ed25519 verification key supplied by the caller, a schema check, and monotonic version protection. A trusted project key, an update source, a persisted version, and runtime application of updates remain pending.

The current JSON fields are `schema_version`, `profile_version`, `published_at`, `mac_client_info`, `mac_user_agent`, `android_client_info`, `android_user_agent`, `plist_content_type`, `sms_content_type`, `xcode_version`, `max_503_retries`, and `two_factor_order`.

Apple endpoint validation lives in Rust and HTTP redirects are disabled. The `claim_for` table supplies GrandSlam plist, SMS and Developer Services MIME types. Offline request tests check plist and SMS headers against the embedded profile. Client information comes from the authenticated session. Incompatible responses during App ID lookup stop registration.

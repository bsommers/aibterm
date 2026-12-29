//! Size, count and age limits that the daemon enforces.

/// Largest mail body, in bytes.
pub const MAIL_MAX_BODY_BYTES: usize = 512 * 1024;
/// Largest mail subject, in bytes.
pub const MAIL_MAX_SUBJECT_BYTES: usize = 1024;
/// Longest recipient or sender name, in bytes.
pub const MAIL_MAX_AGENT_NAME_BYTES: usize = 256;
/// Most queued and leased messages for one recipient.
pub const MAIL_MAX_QUEUED_PER_RECIPIENT: usize = 1000;
/// Most queued and leased messages for all recipients together.
pub const MAIL_MAX_QUEUED_TOTAL: usize = 10_000;
/// Most subject and body bytes over all queued and leased messages.
pub const MAIL_MAX_QUEUED_BYTES: usize = 256 * 1024 * 1024;
/// Longest, and default, message lifetime in seconds (30 days).
pub const MAIL_MAX_TTL_SECS: u64 = 30 * 24 * 60 * 60;
/// Most dead letters kept; also the most replayed originals archived.
pub const DEAD_LETTER_MAX_COUNT: usize = 1000;
/// Most subject and body bytes over all dead letters.
pub const DEAD_LETTER_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Longest a dead letter is kept, in seconds (7 days).
pub const DEAD_LETTER_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;
/// Dead letters in one listing page when the caller names no limit.
pub const DEAD_LETTER_PAGE_DEFAULT: u32 = 100;
/// Most dead letters a caller may ask for in one page.
pub const DEAD_LETTER_PAGE_MAX: u32 = 500;
/// A listing page ends before its serialized messages exceed this many bytes.
pub const DEAD_LETTER_PAGE_MAX_BYTES: usize = 16 * 1024 * 1024;

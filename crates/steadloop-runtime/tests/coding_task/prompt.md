When an agent CLI hits a usage limit, its message often says when the limit ends. Steadloop ignores that and always waits `rate_limit_cooldown_secs`. Make it use the time in the message.

1. In `crates/steadloop-providers/src/failure.rs`, add

   `pub fn limit_reset_at(message: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>>`

   It finds these forms, in any letter case, anywhere in the message:
   - a Unix timestamp in seconds after a pipe: `Claude AI usage limit reached|1767225600`
   - `Retry-After: 120`, in seconds
   - a duration after `try again in`, `retry in`, `resets in` or `reset after`. Durations combine days, hours, minutes and seconds, written long or short: `2 days 3 hours 5 minutes`, `1 hour and 20 minutes`, `2h15m`, `45s`, `1.5s`. Round part seconds up.

   It returns `None` when the message has no such time, when the time is not after `now`, or when it is more than 8 days after `now`. It must never panic, whatever the text or the size of the numbers.

2. In `crates/steadloop-runtime/src/lib.rs`, use it when a provider hits a rate limit. The cooldown ends at the time in the message, but never sooner than 30 seconds from now. Without a time in the message, keep today's behaviour.

3. Add tests for both parts next to the existing ones.

4. `docs/EXECUTION-LIFECYCLE.md` claims more about cooldowns than the code does. Correct what it says about `RATE_LIMITED` so that it matches the new behaviour.

Do not add dependencies and do not commit.

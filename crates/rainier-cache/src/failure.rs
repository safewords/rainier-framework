//! What a cached read does when the cache fails — [`OnCacheFailure`].

use rainier_support::setting_enum;

setting_enum! {
    /// What a cached read does when the store behind it fails.
    ///
    /// Only for reads that have somewhere else to get the answer:
    /// [`CacheExt::remember`](crate::CacheExt::remember) and
    /// `remember_forever`, and `rainier-framework`'s `ModelCache` and
    /// `QueryCache`.
    ///
    /// **Nothing else obeys it.** A plain [`Cache::get`](crate::Cache::get) or
    /// `put` returns its error either way, and so does everything built on
    /// them that is not a cached read: a lock, a session, a one-time code. Nor
    /// does it reach Redis used as something other than a cache — a queue,
    /// broadcasting, a WebSocket relay — where a failure is lost data, not a
    /// slower answer.
    ///
    /// ```
    /// use rainier_cache::OnCacheFailure;
    /// use rainier_support::Setting;
    ///
    /// assert_eq!(OnCacheFailure::default(), OnCacheFailure::Bypass);
    /// assert_eq!(OnCacheFailure::parse("halt").unwrap(), OnCacheFailure::Halt);
    /// ```
    pub enum OnCacheFailure: "cache failure setting" {
        /// Report the failure, get the answer from its source and carry on:
        /// a cache outage makes the application slower, not broken.
        #[default]
        Bypass = "bypass",

        /// Return the error. For an application whose source could not take
        /// the traffic the cache absorbs, and would rather refuse.
        Halt = "halt",
    }
}

    /// DEF-053: retrieve_semantic with an explicit telemetry switch (default false in impls).
    async fn retrieve_semantic_with(
        &self,
        topic: Option<&str>,
        query: &str,
        k: usize,
        _include_telemetry: bool,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        self.retrieve_semantic(topic, query, k).await
    }

    /// DEF-053: search_with_type with an explicit telemetry switch (default false in impls).
    async fn search_with_type_with(
        &self,
        query: &str,
        topic: &str,
        k: usize,
        type_filter: Option<String>,
        _include_telemetry: bool,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        self.search_with_type(query, topic, k, type_filter).await
    }

    /// DEF-054: size in bytes of the live database file (0 when the implementation has none).
    fn store_redb_bytes(&self) -> u64 {
        0
    }

    /// DEF-054: compact the database file in place; error text explains a busy store.
    async fn compact_store(&self) -> Result<CompactOutcome, String> {
        Err("compact_store is not supported by this service implementation".to_string())
    }

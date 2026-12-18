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


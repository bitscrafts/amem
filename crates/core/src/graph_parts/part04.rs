/// Embedded closed-class English stopword list (all lowercase).
///
/// Closed-class words only: articles, pronouns, prepositions, conjunctions,
/// auxiliaries and common adverbs. These carry no topic information in any
/// corpus, so filtering them is universally safe.
///
/// **Deliberately excluded: domain words.** `model`, `spec`, `test`, `agent`,
/// `user`, `path`, `full`, `real` are *corpus facts* here — they are frequent,
/// but they are frequent because this corpus is *about* them. Hiding them by
/// hand would hide real structure. They are handled instead by the max-df rule
/// (see the module docs' part-2 note), which is principled and adapts to the
/// corpus rather than being hardcoded.
///
/// Tokens shorter than 4 characters are removed by the length filter, so the
/// short entries here (`a`, `an`, `of`, `to`, ...) are belt-and-braces for
/// readers of this list; they are also filtered by length either way.
static STOPWORDS: &[&str] = &[
    // --- prior list (kept verbatim) ---
    "that",
    "this",
    "with",
    "from",
    "have",
    "been",
    "will",
    "what",
    "when",
    "where",
    "which",
    "they",
    "their",
    "them",
    "then",
    "than",
    "also",
    "into",
    "more",
    "some",
    "such",
    "most",
    "like",
    "over",
    "only",
    "well",
    "even",
    "back",
    "much",
    "come",
    "here",
    "just",
    "know",
    "take",
    "make",
    "does",
    "your",
    "very",
    "still",
    "each",
    "both",
    "same",
    "other",
    "through",
    "after",
    "before",
    "between",
    "being",
    "those",
    "these",
    "about",
    "would",
    "could",
    "should",
    // --- articles / determiners ---
    "the",
    "and",
    "but",
    "for",
    "nor",
    "yet",
    "all",
    "any",
    "few",
    "own",
    "too",
    "every",
    "another",
    "either",
    "neither",
    "whatever",
    "whichever",
    // --- pronouns ---
    "she",
    "her",
    "hers",
    "him",
    "his",
    "its",
    "our",
    "ours",
    "you",
    "yours",
    "myself",
    "yourself",
    "himself",
    "herself",
    "itself",
    "ourselves",
    "themselves",
    "someone",
    "somebody",
    "something",
    "anyone",
    "anybody",
    "anything",
    "everyone",
    "everybody",
    "everything",
    "nobody",
    "nothing",
    // --- prepositions ---
    "above",
    "across",
    "against",
    "along",
    "among",
    "around",
    "at",
    "below",
    "beneath",
    "beside",
    "beyond",
    "by",
    "despite",
    "down",
    "during",
    "except",
    "inside",
    "near",
    "off",
    "onto",
    "out",
    "outside",
    "past",
    "per",
    "since",
    "throughout",
    "toward",
    "towards",
    "under",
    "underneath",
    "until",
    "unto",
    "upon",
    "within",
    "without",
    // --- conjunctions / connectives ---
    "although",
    "because",
    "however",
    "if",
    "lest",
    "or",
    "provided",
    "so",
    "though",
    "unless",
    "until",
    "whenever",
    "whereas",
    "wherever",
    "whether",
    "while",
    "whilst",
    // --- auxiliaries / modals ---
    "am",
    "are",
    "be",
    "can",
    "cannot",
    "did",
    "do",
    "had",
    "has",
    "is",
    "may",
    "might",
    "must",
    "shall",
    "was",
    "were",
    "won",
    "worth",
    // --- common adverbs / quantifiers ---
    "again",
    "ago",
    "almost",
    "already",
    "always",
    "away",
    "ever",
    "far",
    "hence",
    "how",
    "indeed",
    "instead",
    "never",
    "now",
    "often",
    "once",
    "perhaps",
    "rather",
    "really",
    "scarcely",
    "seldom",
    "since",
    "soon",
    "there",
    "therefore",
    "thus",
    "twice",
    "usually",
    "wasn't",
    "yet",
];

/// spec-05 R2: reject tokens that cannot carry topical meaning.
///
/// These are the measured hubs of the production graph — `2026` alone had
/// 105,132 edges, joined to 78% of every node — and the timestamp/hash
/// fragments (`15t14`, `91d59f_turn`, `2026_16t03`) that a normalisation
/// experiment wrongly promoted because they are *rare*, not because they are
/// meaningful. Rareness is not significance.
///
/// Three rules:
/// - all digits (`2026`)
/// - three or more digits anywhere (`15t14`, `91d59f`)
/// - hex-like and at least 6 characters (`[0-9a-f]{6,}`) — this is what strips
///   the random-looking id fragments while keeping real words, which contain
///   letters outside `a-f` or are too short to match.
fn passes_shape_filter(token: &str) -> bool {
    let digits = token.chars().filter(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return true;
    }
    // all digits, or three-or-more digits
    if digits >= 3 || digits == token.chars().count() {
        return false;
    }
    // hex-like: every char is a hex digit and it is long enough to be an id
    // fragment rather than a word.
    if token.len() >= 6
        && token.chars().all(|c| c.is_ascii_hexdigit())
        && token.chars().any(|c| c.is_ascii_digit())
    {
        return false;
    }
    true
}

/// spec-05 R1: concepts in **position order**.
///
/// Each unigram appears at its token's position. Each bigram appears at the
/// position of its **first** token, so a bigram is adjacent to its constituent
/// unigrams in the output. That adjacency is what lets a sliding window (part 2)
/// capture bigram→unigram containment with no special case, and it is what
/// makes this function usable where `extract_concepts` is not: a `HashSet` has
/// no positions at all.
pub fn concept_sequence(content: &str, tags: &[String]) -> Vec<String> {
    // 1. Concatenate content and tags into a single text blob.
    let tag_str = tags.join(" ");
    let combined = if tag_str.is_empty() {
        content.to_string()
    } else {
        format!("{content} {tag_str}")
    };

    // 2. Tokenize on whitespace and non-alphanumeric characters, lowercase.
    let tokens: Vec<String> = combined
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect();

    // 3. Filter: shape filter (R2), then stopwords and length >= 4.
    let stopword_set: HashSet<&str> = STOPWORDS.iter().copied().collect();
    let filtered: Vec<String> = tokens
        .into_iter()
        .filter(|t| passes_shape_filter(t))
        .filter(|t| t.len() >= 4 && !stopword_set.contains(t.as_str()))
        .collect();

    // 4. Unigrams at their own position, bigrams at the position of their
    //    first token. Order is therefore deterministic (unlike the previous
    //    HashSet-based result).
    let mut sequence: Vec<String> = Vec::with_capacity(filtered.len() * 2);
    for (i, token) in filtered.iter().enumerate() {
        sequence.push(token.clone());
        if let Some(next) = filtered.get(i + 1) {
            sequence.push(format!("{token}_{next}"));
        }
    }
    sequence
}

/// Deduplicate an already-computed [`concept_sequence`] into the distinct
/// concepts it contains, in first-appearance order.
///
/// This exists as its own function — rather than being inlined at each call
/// site — so that [`ConceptGraph::index_item`] and
/// [`ConceptGraph::remove_item`] share exactly one definition of "what a
/// single item contributes to document frequency". Two independent
/// dedup implementations could silently drift (one counting a repeated
/// bigram, the other not); a shared helper cannot.
///
/// Used ONLY for document-frequency accounting. [`window_pairs`] must keep
/// consuming the full, position-ordered `sequence` — a bigram has to sit
/// adjacent to its constituent unigrams for the sliding window to pair it
/// correctly, so deduplicating the pairing input would silently change every
/// edge weight. The dedup happens on this separate view, never on `sequence`
/// itself.
fn dedup_concepts(sequence: &[String]) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut out: Vec<String> = Vec::with_capacity(sequence.len());
    for concept in sequence {
        if seen.insert(concept.as_str()) {
            out.push(concept.clone());
        }
    }
    out
}

/// Extract a deduplicated set of concepts (unigrams union bigrams) from
/// `content` and `tags`, per the algorithm documented on the module-level
/// doc comment.
///
/// This is the **set view**: derived from [`concept_sequence`] via
/// [`dedup_concepts`], in first-appearance order, so the result is
/// deterministic (previously it was `HashSet` iteration order). Callers that
/// only test membership — the Jaccard duplicate proxy in `consolidate.rs`
/// and the conflict detector in `conflict.rs` — are unaffected by the
/// ordering change.
///
/// Tokenization, the shape filter, stopword filtering (embedded closed-class
/// list), the length->=4 filter, and bigram construction all live in
/// [`concept_sequence`]; see the module doc comment's "Prior art" note.
pub fn extract_concepts(content: &str, tags: &[String]) -> Vec<String> {
    dedup_concepts(&concept_sequence(content, tags))
}

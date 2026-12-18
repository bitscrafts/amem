//! Tests for the DEF-050 batching helper (remote first index split by bytes and file count).

use super::*;

#[test]
fn batches_by_file_count_and_never_loses_an_item() {
    let sizes = vec![10; 5];
    let b = batch_indices(&sizes, 1_000_000, 2);
    assert_eq!(b, vec![vec![0, 1], vec![2, 3], vec![4]]);
    let flat: Vec<usize> = b.into_iter().flatten().collect();
    assert_eq!(
        flat,
        vec![0, 1, 2, 3, 4],
        "every item appears exactly once, in order"
    );
}

#[test]
fn batches_by_bytes_and_an_oversize_item_still_gets_its_own_batch() {
    let sizes = vec![100, 100, 5_000, 100];
    let b = batch_indices(&sizes, 250, 100);
    assert_eq!(b, vec![vec![0, 1], vec![2], vec![3]]);
}

#[test]
fn empty_input_makes_no_batches_and_a_single_item_is_one_batch() {
    assert!(batch_indices(&[], 10, 10).is_empty());
    assert_eq!(batch_indices(&[7], 10, 10), vec![vec![0]]);
    // Exactly at the byte limit stays in the same batch (boundary, not over).
    assert_eq!(batch_indices(&[10, 10], 20, 10), vec![vec![0, 1]]);
    assert_eq!(batch_indices(&[10, 10], 19, 10), vec![vec![0], vec![1]]);
}

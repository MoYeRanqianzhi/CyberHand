//! Bounded, ordered tool dispatch. A host declares conflicts on its own
//! prepared operations so the loop needs no knowledge of their resources.
use anyhow::{Result, ensure};
use cyberhand_model_api::MAX_CALLS;
use futures_util::{FutureExt, StreamExt, stream::FuturesUnordered};

/// Run independent jobs as soon as a slot is free. A job waits for *all*
/// earlier conflicts, including those still waiting themselves. The model
/// receives results in request order regardless of completion order.
///
/// Return an ordinary result for a recoverable tool rejection. A fatal
/// error or dropping this future cancels the rest, without retrying any
/// effects. A host that offloads blocking work must guard its commit too.
pub async fn schedule<T, R, F: Future<Output = Result<R>>>(
    mut jobs: Vec<T>,
    parallelism: usize,
    conflicts: impl Fn(&T, &T) -> bool,
    run: impl Fn(usize, T) -> F,
) -> Result<Vec<R>> {
    ensure!(
        parallelism > 0 && jobs.len() <= MAX_CALLS,
        "invalid tool schedule"
    );
    if jobs.len() == 1 {
        return Ok(vec![run(0, jobs.pop().unwrap()).await?]);
    }
    // One bit per provider call keeps dependency checks bounded and avoids
    // allocating a task or a lock per edge. Only earlier jobs can block us.
    let mut waiting = Vec::with_capacity(jobs.len());
    let mut remaining = 0u64;
    for (i, job) in jobs.iter().enumerate() {
        let mut mask = 0u64;
        for (j, earlier) in jobs[..i].iter().enumerate() {
            if conflicts(earlier, job) {
                mask |= 1 << j;
            }
        }
        waiting.push(mask);
        remaining |= 1 << i;
    }
    let mut outputs: Vec<_> = (0..jobs.len()).map(|_| None).collect();
    let mut pending: Vec<_> = jobs.into_iter().map(Some).collect();
    let mut active = FuturesUnordered::new();
    while remaining != 0 {
        for (i, job) in pending.iter_mut().enumerate() {
            if active.len() == parallelism {
                break;
            }
            if waiting[i] & remaining == 0
                && let Some(job) = job.take()
            {
                active.push(run(i, job).map(move |result| (i, result)));
            }
        }
        let (i, result) = active
            .next()
            .await
            .expect("earliest unfinished job is runnable");
        outputs[i] = Some(result?);
        remaining &= !(1 << i);
    }
    Ok(outputs.into_iter().map(Option::unwrap).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[tokio::test]
    async fn pending_conflicts_cannot_be_overtaken_and_unrelated_work_overlaps() -> Result<()> {
        // Job 1 needs both resources. Job 2 must not overtake it even though
        // the first resource is the only one currently held. Job 3 is free.
        let events = RefCell::new(vec![]);
        let unblock = tokio::sync::Notify::new();
        let result = schedule(
            vec![1, 3, 2, 4],
            2,
            |a, b| a & b != 0,
            async |i, _| {
                events.borrow_mut().push(i);
                if i == 0 {
                    unblock.notified().await;
                } else if i == 3 {
                    unblock.notify_one();
                }
                Ok(i)
            },
        );
        let results = tokio::time::timeout(std::time::Duration::from_secs(2), result).await??;
        assert_eq!(events.into_inner(), [0, 3, 1, 2]);
        assert_eq!(results, [0, 1, 2, 3]);
        Ok(())
    }

    #[tokio::test]
    async fn capacity_and_fatal_errors_block_further_dispatch() {
        let started = Cell::new(0);
        let result = schedule(
            vec![(); MAX_CALLS],
            2,
            |_, _| false,
            |i, _| {
                started.set(started.get() + 1);
                async move {
                    if i == 0 {
                        std::future::pending::<()>().await;
                    }
                    Err::<(), _>(anyhow::anyhow!("cancelled"))
                }
            },
        )
        .await;
        assert!(result.is_err());
        assert_eq!(started.get(), 2);
    }
}

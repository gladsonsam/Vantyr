-- Historical attribution must survive account deletion without rewriting an
-- immutable policy row. 0077's SET NULL action conflicts with its unconditional
-- no-update trigger. Drop ONLY this live-user FK; retain the nullable UUID,
-- stored values, body/digest, all metadata and network_policies_no_update.
--
-- INTEGRATION GATE: do not integrate/apply without ALL revision writers using
-- transaction-bound live_policy_publisher_on_conn after household locking and
-- before dashboard-origin/downstream locks, with missing actors denied.
-- An admin-grant lookup alone does not lock the user. A late INSERT check does
-- not satisfy the lock order. Account deletion still needs its ordered service.
ALTER TABLE network_policies
    DROP CONSTRAINT network_policies_published_by_fkey;

COMMENT ON COLUMN network_policies.published_by IS
    'Immutable historical publisher UUID, nullable for legacy unknown attribution. Not live identity or authority; new writes require a transaction-held live-user lock and current authorization. Account deletion preserves the stored UUID; old NULL values are not backfilled.';

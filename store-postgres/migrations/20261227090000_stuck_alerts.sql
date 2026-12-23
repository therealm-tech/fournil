-- The blocked tickets `ticket.stuck` was sent for: one row per ticket, with the time it was
-- blocked since, so that a restart does not send the event again.
CREATE TABLE stuck_alerts (
    forge text NOT NULL,
    repository_path text NOT NULL,
    issue bigint NOT NULL,
    blocked_since timestamptz NOT NULL,
    PRIMARY KEY (forge, repository_path, issue)
);

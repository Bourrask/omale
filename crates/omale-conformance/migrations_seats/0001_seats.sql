CREATE TABLE seats (
    org_id TEXT NOT NULL,
    name   TEXT NOT NULL,
    PRIMARY KEY (org_id, name)
);
-- What each fold could see of `seats`, outside row-level security.
CREATE TABLE seen (
    org_id  TEXT NOT NULL,
    name    TEXT NOT NULL,
    visible BIGINT NOT NULL,
    PRIMARY KEY (org_id, name)
);

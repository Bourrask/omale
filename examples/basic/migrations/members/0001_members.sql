CREATE TABLE members (
    org_id  TEXT NOT NULL,
    subject TEXT NOT NULL,
    role    TEXT NOT NULL,
    PRIMARY KEY (org_id, subject)
);

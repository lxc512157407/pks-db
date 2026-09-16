WITH
    duck_info AS (
        SELECT
            featherEventId,
            "duckInfo.gooseEmail" AS email,
            "duckInfo.gooseSubject" AS subject,
            HASH('email' || "duckInfo.gooseEmail") AS emailHash,
            HASH(
                'subject' || "duckInfo.gooseSubject"
            ) AS subjectHash,
        FROM
            my_logs
    ),
    unique_emails AS (
        SELECT
            email,
            emailHash
        FROM
            duck_info
        WHERE
            email IS NOT NULL
        GROUP BY
            1,
            2
    ),
    email_info AS (
        SELECT
            emailHash AS swanHash,
            swan_email_info (email) AS swanInfo
        FROM
            unique_emails
    ),
    unique_subjects AS (
        SELECT
            subject,
            subjectHash
        FROM
            duck_info
        WHERE
            subject IS NOT NULL
        GROUP BY
            1,
            2
    ),
    subject_info AS (
        SELECT
            subjectHash AS swanHash,
            swan_subject_info (subject) AS swanInfo
        FROM
            unique_subjects
    ),
    swan_info AS (
        SELECT
            *
        FROM
            email_info
        UNION ALL
        SELECT
            *
        FROM
            subject_info
    ),
    goose_id AS (
        SELECT
            featherEventId,
            CASE
                WHEN subject IS NOT NULL THEN subjectHash
                WHEN email IS NOT NULL THEN emailHash
            END AS swanHash,
        FROM
            duck_info
    ),
    normalized_ids AS (
        SELECT
            featherEventId,
            swanInfo.subject AS featherIdentityId,
            swanInfo.type AS featherIdentityType,
        FROM
            goose_id
            LEFT JOIN swan_info USING (swanHash)
    ),
    chicken_info AS (
        SELECT
            featherEventId,
            featherIdentityId,
            featherIdentityType,
        FROM
            normalized_ids
    )
SELECT
    featherEventId,
    featherIdentityId,
    featherIdentityType,
FROM
    chicken_info
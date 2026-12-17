-- Checks on a database made from a report of the macOS system volume
-- ('Macintosh HD', `mtree -p /`). Run by probe-system-volume.sh:
--     duckdb -readonly system.duckdb < scripts/system-volume-checks.sql
-- Each check prints what it looks for. The signs of an mtree that was thrown off
-- by a firmlink (K1, K3) are: the same path twice, directories that share an
-- inode, and entries with the inode of the root.

SELECT 'entries (the ".." rows are not counted)' AS check, count(*) AS n
FROM mtree_entries WHERE path IS NOT NULL;

-- Top-level names, with the number of entries at and below each: a firmlink
-- shows what is below it if mtree went in.
SELECT 'top-level names and the entries at and below them' AS check;
SELECT split_part(path, '/', 2) AS top, count(*) AS entries
FROM mtree_entries WHERE path LIKE './%'
GROUP BY 1 ORDER BY 2 DESC, 1;

SELECT 'paths that occur twice (expect none)' AS check;
SELECT path, count(*) AS times FROM mtree_entries
WHERE path IS NOT NULL GROUP BY path HAVING count(*) > 1
ORDER BY 2 DESC, 1 LIMIT 20;

SELECT 'directories that share an inode (expect none)' AS check;
SELECT inode, list(path) AS paths FROM mtree_entries
WHERE entry_type = 'dir' AND inode IS NOT NULL
GROUP BY inode HAVING count(*) > 1 ORDER BY 1 LIMIT 20;

SELECT 'entries with the inode of the root (expect none)' AS check;
SELECT path FROM mtree_entries
WHERE inode = (SELECT inode FROM mtree_entries WHERE path = '.') AND path <> '.'
ORDER BY 1 LIMIT 20;

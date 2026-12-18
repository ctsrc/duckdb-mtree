-- Checks on a database made from a report of the macOS system volume
-- ('Macintosh HD', `mtree -p /`). Run by probe-system-volume.sh:
--     duckdb -readonly system.duckdb < scripts/system-volume-checks.sql
-- Each check prints what it looks for. The signs of an mtree that was thrown off
-- by a firmlink (K1, K3) are: the data volume in the report (mtree walks into
-- /System/Volumes/Data when `-x` does not stop it), the same path twice, and
-- directories that share an inode. Inode 2 is left out where inodes are
-- compared: it is the root of every APFS volume, so `.` and every mount point
-- listed in the report have it.

SELECT 'entries (the ".." rows are not counted)' AS check, count(*) AS n
FROM mtree_entries WHERE path IS NOT NULL;

-- Top-level names, with the number of entries at and below each: a firmlink
-- shows what is below it if mtree went in.
SELECT 'top-level names and the entries at and below them' AS check;
SELECT split_part(path, '/', 2) AS top, count(*) AS entries
FROM mtree_entries WHERE path LIKE './%'
GROUP BY 1 ORDER BY 2 DESC, 1;

SELECT 'entries below ./System/Volumes/Data (expect none: the data volume is not part of the system volume)' AS check;
SELECT count(*) AS entries, min(source_line) AS first_line
FROM mtree_entries WHERE path LIKE './System/Volumes/Data/%';

SELECT 'paths that occur twice (expect none)' AS check;
SELECT path, count(*) AS times FROM mtree_entries
WHERE path IS NOT NULL GROUP BY path HAVING count(*) > 1
ORDER BY 2 DESC, 1 LIMIT 20;

SELECT 'directories that share an inode, other than 2 (expect none)' AS check;
SELECT inode, list(path) AS paths FROM mtree_entries
WHERE entry_type = 'dir' AND inode IS NOT NULL AND inode <> 2
GROUP BY inode HAVING count(*) > 1 ORDER BY 1 LIMIT 20;

SELECT 'entries with the inode of the root, if that is not 2 (expect none)' AS check;
SELECT path FROM mtree_entries
WHERE inode = (SELECT inode FROM mtree_entries WHERE path = '.') AND path <> '.'
  AND (SELECT inode FROM mtree_entries WHERE path = '.') <> 2
ORDER BY 1 LIMIT 20;

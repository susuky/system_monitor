"""On-demand, mount-local directory usage for the terminal disk explorer."""

from dataclasses import dataclass
import os
import stat


@dataclass(frozen=True)
class DiskEntry:
    path: str
    size: int | None
    directory: bool
    errors: int = 0


def _path_key(path):
    return os.path.normcase(os.path.abspath(path))


class DiskTree:
    """One recursive traversal, retaining directory totals rather than every file."""

    def __init__(self, path, mountpoints=()):
        self.root = os.path.abspath(path)
        self.device = os.stat(self.root).st_dev
        self.excluded = {_path_key(mount) for mount in mountpoints} - {_path_key(self.root)}
        self.directories = {}
        self.duplicates = set()
        self._linked = set()

    def inspect(self, entry, cached=False):
        try:
            # Windows DirEntry.stat omits volume and file identity.
            info = os.stat(entry.path, follow_symlinks=False) if os.name == "nt" else entry.stat(follow_symlinks=False)
        except OSError:
            return DiskEntry(entry.path, None, False, 1)
        directory = stat.S_ISDIR(info.st_mode)
        reparse = getattr(info, "st_file_attributes", 0) & getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0)
        if (info.st_dev != self.device or reparse
                or (directory and self.excluded and _path_key(entry.path) in self.excluded)):
            return None
        if not directory and info.st_nlink > 1 and info.st_ino:
            if cached:
                if entry.path in self.duplicates:
                    return DiskEntry(entry.path, 0, False)
            else:
                key = (info.st_dev, info.st_ino)
                if key in self._linked:
                    self.duplicates.add(entry.path)
                    return DiskEntry(entry.path, 0, False)
                self._linked.add(key)
        allocated = getattr(info, "st_blocks", None)
        amount = allocated * 512 if allocated is not None else (0 if directory else info.st_size)
        return DiskEntry(entry.path, amount, directory)

    def children(self, path, cancelled, cached=False):
        with os.scandir(path) as children:
            for entry in children:
                if cancelled():
                    return
                row = self.inspect(entry, cached)
                if row is not None:
                    yield row

    def subtree(self, root, cancelled):
        stack = [(root, None)]
        while stack and not cancelled():
            row, children = stack.pop()
            if children is not None:
                total = row.size or 0
                errors = row.errors
                for child in children:
                    result = self.directories[child.path]
                    total += result.size or 0
                    errors += result.errors
                self.directories[row.path] = DiskEntry(row.path, total, True, errors)
                continue
            total, errors, folders = row.size or 0, row.errors, []
            try:
                for child in self.children(row.path, cancelled):
                    if child.directory:
                        folders.append(child)
                    else:
                        total += child.size or 0
                        errors += child.errors
            except OSError:
                errors += 1
            stack.append((DiskEntry(row.path, total, True, errors), folders))
            stack.extend((folder, None) for folder in reversed(folders))
        return self.directories.get(root.path)

    def scan(self, cancelled=lambda: False, *, preview=False):
        """Publish a shallow preview, then completed direct-child totals."""
        rows = list(self.children(self.root, cancelled))
        if cancelled():
            return
        if preview:
            yield [DiskEntry(row.path, None, True) if row.directory else row for row in rows]
        for row in rows:
            if cancelled():
                return
            result = self.subtree(row, cancelled) if row.directory else row
            if cancelled():
                return
            if result is not None and (row.directory or not preview):
                yield [result]
        self._linked.clear()

    def cached_children(self, path, cancelled):
        """Only enumerate direct children; cached directory totals are reused."""
        return [self.directories.get(row.path, DiskEntry(row.path, None, True)) if row.directory else row
                for row in self.children(path, cancelled, cached=True)]


def directory_usage(path, mountpoints=(), cancelled=lambda: False):
    """Yield direct children with recursive sizes; never traverse other mounts or links."""
    tree = DiskTree(path, mountpoints)
    for batch in tree.scan(cancelled):
        yield from batch

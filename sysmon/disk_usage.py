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


def directory_usage(path, mountpoints=(), cancelled=lambda: False):
    """Yield direct children with recursive sizes; never traverse other mounts or links.

    Linux reports allocated blocks, Windows reports logical file bytes. Cancellation
    is checked during traversal, so closing the explorer stops filesystem work.
    """
    root = _path_key(path)
    device = os.stat(path).st_dev
    excluded = {_path_key(mount) for mount in mountpoints} - {root}
    # Only files with multiple links need tracking. Count an allocated inode once.
    linked = set()

    def inspect(entry):
        try:
            # Windows DirEntry.stat omits volume and file identity.
            info = os.stat(entry.path, follow_symlinks=False) if os.name == "nt" else entry.stat(follow_symlinks=False)
        except OSError:
            return None, False, 1, False
        directory = stat.S_ISDIR(info.st_mode)
        reparse = getattr(info, "st_file_attributes", 0) & getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0)
        if info.st_dev != device or _path_key(entry.path) in excluded or reparse:
            return 0, False, 0, True
        if not directory and info.st_nlink > 1 and info.st_ino:
            key = (info.st_dev, info.st_ino)
            if key in linked:
                return 0, False, 0, False
            linked.add(key)
        allocated = getattr(info, "st_blocks", None)
        amount = allocated * 512 if allocated is not None else (0 if directory else info.st_size)
        return amount, directory, 0, False

    def subtree(entry):
        amount, directory, errors, skip = inspect(entry)
        if skip or not directory:
            return amount, directory, errors, skip
        total = amount or 0
        pending = [entry.path]
        while pending:
            if cancelled():
                return None, directory, errors, False
            try:
                with os.scandir(pending.pop()) as children:
                    for child in children:
                        if cancelled():
                            return None, directory, errors, False
                        value, is_dir, failed, skip_child = inspect(child)
                        if skip_child:
                            continue
                        total += value or 0
                        errors += failed
                        if is_dir:
                            pending.append(child.path)
            except OSError:
                errors += 1
        return total, directory, errors, False

    with os.scandir(path) as children:
        for entry in children:
            if cancelled():
                return
            amount, directory, errors, skip = subtree(entry)
            if cancelled():
                return
            if not skip:
                yield DiskEntry(entry.path, amount, directory, errors)

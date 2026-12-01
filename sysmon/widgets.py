"""Single-line terminal tables, with Textual 6 cursor and mouse behavior."""

from rich.cells import set_cell_size
from rich.segment import Segment
from rich.style import Style
from rich.text import Text
from textual._two_way_dict import TwoWayDict
from textual.widgets import DataTable
from textual.binding import Binding


class PlainDataTable(DataTable):
    def set_header_labels(self, labels):
        for key, label in labels:
            column = self.columns[key]
            column.label = Text(label)
            column.content_width = max(column.content_width, column.label.cell_len)
        # Textual 6 caches the entire header line by update count.
        self._update_count += 1
        self._require_update_dimensions = True
        self.check_idle()
        self.refresh()

    def order_by_row_keys(self, keys):
        # Displayed values may repeat (for example a PID on two GPUs).
        self._row_locations = TwoWayDict({self.rows[key].key: i for i, key in enumerate(keys)})
        self._update_count += 1
        self.refresh()

    def _render_cell(self, row_index, column_index, base_style, width, cursor=False, hover=False):
        header = row_index == -1
        label = column_index == -1
        row_key = self._header_row_key if header else self._row_locations.get_key(row_index)
        row_label, cells = self._get_row_renderables(row_index)
        cell = row_label if label else cells[column_index]
        height = self.header_height if header else self.rows[row_key].height
        padding = self.cell_padding
        if (height != 1 or not isinstance(cell, Text) or cell.style or cell.spans
                or cell.justify not in (None, "default", "left")
                or cell.overflow not in (None, "fold", "crop")
                or "\n" in cell.plain or "\t" in cell.plain or width < padding * 2):
            return super()._render_cell(row_index, column_index, base_style, width, cursor, hover)
        fixed = not header and not label and (row_index < self.fixed_rows or column_index < self.fixed_columns)
        # Position preserves click metadata after sorting. The actual text lets
        # unchanged cells survive another cell's update in the same table.
        cache_key = (
            row_index, column_index, cell.plain, width, padding, base_style,
            cursor, hover, fixed, self.show_cursor, self._show_hover_cursor,
            self.cursor_foreground_priority, self.cursor_background_priority,
            self._pseudo_class_state,
        )
        cached = self._cell_render_cache.get(cache_key)
        if cached is not None:
            return cached
        component, post = self._get_styles_to_render_cell(
            header, label, fixed, hover, cursor, self.show_cursor,
            self._show_hover_cursor, self.cursor_foreground_priority == "css",
            self.cursor_background_priority == "css",
        )
        style = base_style + Style.from_meta({"row": row_index, "column": column_index}) + component + post
        text = " " * padding + set_cell_size(cell.plain, width - padding * 2) + " " * padding
        result = [[Segment(text, style)]]
        self._cell_render_cache[cache_key] = result
        return result


class CommandDataTable(PlainDataTable):
    BINDINGS = [Binding("enter", "select_cursor", "完整指令", key_display="Enter")]

    def _update_column_widths(self, updated_cells):
        other_cells = {cell for cell in updated_cells if cell.column_key != "command"}
        if len(other_cells) != len(updated_cells) and "command" in self.columns:
            # Commands are single-line Text. Measure the column once per batch,
            # including rows whose values changed again before Textual went idle.
            column = self.columns["command"]
            width = max((cell.cell_len for cell in self.get_column("command")), default=0)
            column.content_width = max(column.label.cell_len, width)
        super()._update_column_widths(other_cells)

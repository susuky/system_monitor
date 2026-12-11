"""Use a single mouse-tracking mode for the lifetime of a terminal session."""

from textual.drivers.linux_driver import LinuxDriver


class LinuxMouseDriver(LinuxDriver):
    """Button tracking works with SSH terminals that don't support 1003.

    1002 reports clicks, wheel events and motion while a button is pressed.
    Never renegotiate tracking when entering or leaving a modal screen.
    """

    def _enable_mouse_support(self):
        if self._mouse:
            self.write("\x1b[?1006h\x1b[?1000h\x1b[?1002h")
            self.flush()

    def _disable_mouse_support(self):
        if self._mouse:
            self.write("\x1b[?1002l")
        super()._disable_mouse_support()

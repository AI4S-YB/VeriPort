#!/bin/sh
# Open VeriPort in the browser. For Linux and for Windows with WSL.
# In a release archive this file is at the top, next to bin/; arguments are passed on, e.g. --port 8080.
exec "$(dirname "$0")/bin/veriport" web "$@"

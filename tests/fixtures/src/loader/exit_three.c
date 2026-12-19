// A guest that exits with a nonzero code: the dev exit events must carry
// that code, not a placeholder, so the Threads tab can name it. No stdio:
// the point of this fixture is the exit code alone.
int main(void) {
    return 3;
}

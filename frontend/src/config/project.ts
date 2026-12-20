/**
 * Project identity constants shared across the UI.
 *
 * Single source of truth for the repository links: the header, the editor
 * menu and the "Star on GitHub" banner all read from here, so moving the
 * repository is a one-line change.
 */
export const PROJECT_NAME = 'MCU-Maker';

export const GITHUB_OWNER = 'walthercurodelacruz';

export const GITHUB_REPO = 'MCU-MAKER';

export const GITHUB_URL = `https://github.com/${GITHUB_OWNER}/${GITHUB_REPO}`;

export const GITHUB_README_URL = `${GITHUB_URL}#readme`;

export const GITHUB_RELEASES_URL = `${GITHUB_URL}/releases`;

export const GITHUB_ISSUES_URL = `${GITHUB_URL}/issues`;

export const WALTHER_BLOG_URL = 'https://blog.walthercuro.com/';

/**
 * Official MCU Maker project extension (`.mcum` — MCU Maker Project).
 * Chosen over `.mcu` because `.mcu` collides with legacy Nokia DCT4 flash images,
 * embedded binary MCU firmware dumps, and Android head-unit MCU update binaries.
 * `.vlx` remains supported as a read-only legacy import format.
 */
export const PROJECT_FILE_EXTENSION = '.mcum';
export const LEGACY_PROJECT_FILE_EXTENSION = '.vlx';

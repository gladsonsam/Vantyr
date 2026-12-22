# Third-party codec notices

The agent encodes live video with Cisco's OpenH264, compiled in from the
`openh264` crate. Its notice, `openh264-BSD-2-Clause.txt`, ships with every agent
package.

The other files here belong to agent versions up to 0.2.2, which linked x264,
libyuv and a voxl fork. Current builds contain none of them, and the files are
not packaged.

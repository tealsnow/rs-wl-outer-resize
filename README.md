A quick demo to show the ability to set the geometry of window to be larger than what it is treated as.

This useful is for two main purposes: resize handles and shadows.

This just showcases the resize handles with a blue border around the window. Try it out by performing a drag anywhere on the blue.

The way it works is that the client informs the server that the "real" window is smaller than what it actually has. This means that the server treats what the client says in the "real" window region as the window while the client can still get events for and render in the outside region. In my case with the niri compositor what it looks like is that the chequerboard region is tiled as it normally would and has a border around it while the blue extends past that.

This is implemented for you in something like gtk.

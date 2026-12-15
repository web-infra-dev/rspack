export default function () {
	return import(/* webpackPrefetch: true, webpackChunkName: "child" */ "./child");
}

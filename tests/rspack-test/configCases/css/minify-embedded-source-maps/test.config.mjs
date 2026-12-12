import { SourceMapConsumer } from "source-map";

export default {
	moduleScope(scope) {
		scope.__NodeBuffer = Buffer;
		scope.__SourceMapConsumer = SourceMapConsumer;
	}
};
